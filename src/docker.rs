use crate::{app::{App, Item}, theme::*};
use bollard::{
    container::*,
    errors::Error,
    image::{CreateImageOptions, ListImagesOptions, PruneImagesOptions, RemoveImageOptions},
    models::{ContainerSummary, HostConfig, PortBinding, PortTypeEnum},
    network::ListNetworksOptions,
    volume::{ListVolumesOptions, PruneVolumesOptions},
    Docker,
};
use futures_util::{StreamExt, TryStreamExt};
use std::{collections::HashMap, time::{SystemTime, UNIX_EPOCH}};
use std::time::Duration;
use tokio::{net::TcpStream, sync::mpsc::UnboundedSender, time::timeout};

pub enum Action {
    Start, Stop, Kill, Restart, Pause, Unpause, Remove, RemoveImage, Pull, Cleanup,
    Run([String; 3]), // ports, variables, volumes
    Rebind { private: u16, host: u16 },
}

async fn create_and_start(docker: &Docker, image: &str, form: [String; 3]) -> Result<(), Error> {
    let words = |t: &str| t.split_whitespace().map(String::from).collect::<Vec<_>>();
    let [ports, env, volumes] = form;
    let mut exposed = HashMap::new();
    let mut bindings = HashMap::new();
    // each port is written as host:container
    for pair in words(&ports) {
        if let Some((host, inside)) = pair.split_once(':') {
            let key = format!("{inside}/tcp");
            exposed.insert(key.clone(), HashMap::new());
            let binding = PortBinding { host_ip: None, host_port: Some(host.to_string()) };
            bindings.insert(key, Some(vec![binding]));
        }
    }
    let config = Config {
        image: Some(image.to_string()),
        env: Some(words(&env)),
        exposed_ports: Some(exposed),
        host_config: Some(HostConfig {
            port_bindings: Some(bindings),
            binds: Some(words(&volumes)),
            ..Default::default()
        }),
        ..Default::default()
    };
    let new = docker.create_container(None::<CreateContainerOptions<String>>, config).await?;
    docker.start_container(&new.id, None::<StartContainerOptions<String>>).await
}

async fn perform(docker: &Docker, action: Action, id: &str) -> Result<(), Error> {
    match action {
        Action::Start => docker.start_container(id, None::<StartContainerOptions<String>>).await,
        Action::Stop => docker.stop_container(id, None::<StopContainerOptions>).await,
        Action::Kill => docker.kill_container(id, None::<KillContainerOptions<String>>).await,
        Action::Restart => docker.restart_container(id, None::<RestartContainerOptions>).await,
        Action::Pause => docker.pause_container(id).await,
        Action::Unpause => docker.unpause_container(id).await,
        Action::Remove => docker.remove_container(id, None::<RemoveContainerOptions>).await,
        Action::RemoveImage => docker
            .remove_image(id, None::<RemoveImageOptions>, None)
            .await
            .map(|_| ()),
        Action::Cleanup => {
            docker.prune_images(None::<PruneImagesOptions<String>>).await?;
            docker.prune_volumes(None::<PruneVolumesOptions<String>>).await.map(|_| ())
        }
        Action::Rebind { private, host } => rebind(docker, id, private, host).await,
        Action::Run(form) => create_and_start(docker, id, form).await,
        Action::Pull => {
            // without a tag, the API would download every tag
            let last = id.rsplit('/').next().unwrap_or(id);
            let name = if last.contains(':') || last.contains('@') {
                id.to_string()
            } else {
                format!("{id}:latest")
            };
            let options = CreateImageOptions { from_image: name, ..Default::default() };
            docker.create_image(Some(options), None, None).try_collect::<Vec<_>>().await.map(|_| ())
        }
    }
}

// Run an action in the background so the screen does not freeze
pub fn start_job(docker: &Docker, tx: &UnboundedSender<String>, app: &mut App, action: Action, id: String) {
    let (docker, tx) = (docker.clone(), tx.clone());
    app.status = "Working...".to_string();
    tokio::spawn(async move {
        let message = match perform(&docker, action, &id).await {
            Ok(()) => "Done".to_string(),
            Err(e) => format!("Error: {e}"),
        };
        let _ = tx.send(message);
    });
}

// Names of the given containers, or "none"
fn names_of<'a>(containers: impl Iterator<Item = &'a ContainerSummary>) -> String {
    let names: Vec<String> = containers
        .flat_map(|c| c.names.iter().flatten())
        .map(|name| name.trim_start_matches('/').to_string())
        .collect();
    if names.is_empty() { "none".to_string() } else { names.join(", ") }
}

// Show labels or options one per line
fn pairs(map: &HashMap<String, String>) -> String {
    let mut lines: Vec<String> = map.iter().map(|(k, v)| format!("  {k} = {v}")).collect();
    lines.sort();
    if lines.is_empty() { "  none".to_string() } else { lines.join("\n") }
}

async fn load(docker: &Docker) -> Result<[Vec<Item>; 5], Error> {
    let options = ListContainersOptions::<String> { all: true, ..Default::default() };
    let raw = docker.list_containers(Some(options)).await?;
    let containers = raw
        .clone()
        .into_iter()
        .map(|c| {
            let name = c.names.unwrap_or_default().join(", ").replace('/', "");
            let state = c.state.unwrap_or_default();
            let ports: Vec<String> = c
                .ports
                .unwrap_or_default()
                .iter()
                .map(|p| match p.public_port {
                    Some(public) => format!("{public}->{}", p.private_port),
                    None => p.private_port.to_string(),
                })
                .collect();
            let id = c.id.unwrap_or_default();
            Item {
                color: match state.as_str() {
                    "running" => GREEN,
                    "paused" | "restarting" => YELLOW,
                    _ => RED,
                },
                details: format!(
                    "Name:    {name}\nImage:   {}\nState:   {state}\nStatus:  {}\nPorts:   {}\nCommand: {}\nID:      {id}",
                    c.image.unwrap_or_default(),
                    c.status.unwrap_or_default(),
                    ports.join(", "),
                    c.command.unwrap_or_default(),
                ),
                label: name,
                id,
            }
        })
        .collect();

    let images = docker
        .list_images(None::<ListImagesOptions<String>>)
        .await?
        .into_iter()
        .map(|i| {
            let tag = i.repo_tags.first().cloned();
            let label = tag.clone().unwrap_or_else(|| "<untagged>".to_string());
            let used_by = names_of(raw.iter().filter(|c| c.image_id.as_ref() == Some(&i.id)));
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
            let age = (now.as_secs() as i64 - i.created) / 86_400;
            Item {
                color: CYAN,
                details: format!(
                    "Tags:    {}\nSize:    {} MB\nCreated: {age} days ago\nUsed by: {used_by}\nID:      {}\nDigest:  {}\nParent:  {}\nLabels:\n{}",
                    i.repo_tags.join(", "),
                    i.size / 1_000_000,
                    i.id,
                    i.repo_digests.join(", "),
                    i.parent_id,
                    pairs(&i.labels),
                ),
                id: tag.unwrap_or(i.id),
                label,
            }
        })
        .collect();

    let volumes = docker
        .list_volumes(None::<ListVolumesOptions<String>>)
        .await?
        .volumes
        .unwrap_or_default()
        .into_iter()
        .map(|v| {
            let used_by = names_of(raw.iter().filter(|c| {
                c.mounts.iter().flatten().any(|m| m.name.as_ref() == Some(&v.name))
            }));
            Item {
                color: PURPLE,
                details: format!(
                    "Name:    {}\nDriver:  {}\nScope:   {}\nCreated: {}\nUsed by: {used_by}\nPath:    {}\nLabels:\n{}\nOptions:\n{}",
                    v.name,
                    v.driver,
                    v.scope.map(|x| x.to_string()).unwrap_or_default(),
                    v.created_at.map(|x| x.to_string()).unwrap_or_default(),
                    v.mountpoint,
                    pairs(&v.labels),
                    pairs(&v.options),
                ),
                id: v.name.clone(),
                label: v.name,
            }
        })
        .collect();

    let networks = docker
        .list_networks(None::<ListNetworksOptions<String>>)
        .await?
        .into_iter()
        .map(|n| {
            let name = n.name.unwrap_or_default();
            let id = n.id.unwrap_or_default();
            Item {
                color: BLUE,
                details: format!(
                    "Name:   {name}\nDriver: {}\nScope:  {}\nID:     {id}",
                    n.driver.unwrap_or_default(),
                    n.scope.unwrap_or_default()
                ),
                label: name,
                id,
            }
        })
        .collect();

    let ports = load_ports(&raw).await;

    Ok([containers, images, volumes, networks, ports])
}

pub async fn refresh(docker: &Docker, app: &mut App) {
    match load(docker).await {
        Ok(panels) => app.panels = panels,
        Err(e) => app.status = format!("Error: {e}"),
    }
    for i in 0..5 {
        let last = app.visible(i).len().saturating_sub(1);
        app.selected[i] = app.selected[i].min(last);
    }
}

pub async fn load_logs(docker: &Docker, app: &mut App) {
    app.logs.clear();
    if app.focus != 0 {
        return;
    }
    let Some(id) = app.current().map(|i| i.id.clone()) else { return };
    let options = LogsOptions::<String> {
        stdout: true,
        stderr: true,
        tail: "500".to_string(),
        ..Default::default()
    };
    let lines: Vec<_> = docker.logs(&id, Some(options)).collect().await;
    for line in lines.into_iter().flatten() {
        let clean: String = line.to_string().chars().filter(|c| !c.is_control()).collect();
        app.logs.push_str(&clean);
        app.logs.push('\n');
    }
}

// CPU (tenths of a percent) and memory (MB) of one container
pub async fn stats(docker: &Docker, id: &str) -> Option<(u64, u64)> {
    let options = StatsOptions { stream: false, one_shot: false };
    let mut stream = std::pin::pin!(docker.stats(id, Some(options)));
    let s = stream.next().await?.ok()?;
    let used = s.cpu_stats.cpu_usage.total_usage.saturating_sub(s.precpu_stats.cpu_usage.total_usage);
    let system = s.cpu_stats.system_cpu_usage?.saturating_sub(s.precpu_stats.system_cpu_usage?);
    let cores = s.cpu_stats.online_cpus.unwrap_or(1);
    let cpu = used as f64 / system.max(1) as f64 * cores as f64 * 1000.0;
    Some((cpu as u64, s.memory_stats.usage.unwrap_or(0) / 1_000_000))
}

// One row for every TCP port of the running containers
async fn load_ports(raw: &[ContainerSummary]) -> Vec<Item> {
    let mut items = Vec::new();
    for c in raw.iter().filter(|c| c.state.as_deref() == Some("running")) {
        let id = c.id.clone().unwrap_or_default();
        let name = names_of(std::iter::once(c));
        for p in c.ports.iter().flatten() {
            if matches!(p.typ, Some(PortTypeEnum::UDP)) {
                continue;
            }
            let private = p.private_port;
            let (label, status, color) = match p.public_port {
                Some(public) => {
                    let connect = TcpStream::connect(("127.0.0.1", public));
                    let url = format!("http://localhost:{public}");
                    if matches!(timeout(Duration::from_millis(200), connect).await, Ok(Ok(_))) {
                        (url, "Open", GREEN)
                    } else {
                        (url, "Not reachable", RED)
                    }
                }
                None => (format!("{name}:{private}"), "Not published", YELLOW),
            };
            let details = format!(
                "URL:       {label}\nStatus:    {status}\nContainer: {name}\nPort:      {private}\n\nPress m to change the host port"
            );
            items.push(Item { id: id.clone(), label, color, details });
        }
    }
    // Docker lists IPv4 and IPv6 separately, so drop the repeats
    items.sort_by(|a, b| (&a.label, &a.id).cmp(&(&b.label, &b.id)));
    items.dedup_by(|a, b| a.label == b.label && a.id == b.id);
    items
}

// Docker cannot change the ports of an existing container, so make a new one.
// The old container is stopped and renamed, never deleted.
async fn rebind(docker: &Docker, id: &str, private: u16, host: u16) -> Result<(), Error> {
    let old = docker.inspect_container(id, None::<InspectContainerOptions>).await?;
    let name = old.name.unwrap_or_default().trim_start_matches('/').to_string();
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let backup = format!("{name}-old-{seconds}");

    let mut config: Config<String> = old.config.map(Config::from).unwrap_or_default();
    config.hostname = None;
    let key = format!("{private}/tcp");
    config.exposed_ports.get_or_insert_with(Default::default).insert(key.clone(), HashMap::new());
    let mut host_config = old.host_config.unwrap_or_default();
    let binding = PortBinding { host_ip: None, host_port: Some(host.to_string()) };
    host_config.port_bindings.get_or_insert_with(Default::default).insert(key, Some(vec![binding]));
    config.host_config = Some(host_config);

    docker.stop_container(id, None::<StopContainerOptions>).await?;
    docker.rename_container(id, RenameContainerOptions { name: backup }).await?;

    let options = CreateContainerOptions { name: name.clone(), platform: None };
    let failure = match docker.create_container(Some(options), config).await {
        Ok(new) => match docker.start_container(&new.id, None::<StartContainerOptions<String>>).await {
            Ok(()) => return Ok(()),
            Err(e) => {
                docker.remove_container(&new.id, None::<RemoveContainerOptions>).await?;
                e
            }
        },
        Err(e) => e,
    };
    // something went wrong: put the old container back
    docker.rename_container(id, RenameContainerOptions { name }).await?;
    docker.start_container(id, None::<StartContainerOptions<String>>).await?;
    Err(failure)
}