//! Explicitly opened folders in a repository. A Home row has its own directory
//! but still uses the server's project ID for Git, permissions and sessions.
use opencode_kit::model::Project;
use opencode_kit::path::{contains, same_directory};
use rune::Tx;
use serde_json::{Value, json};

use super::host::storage_update_host;
use super::{ProjectsHost, folder_name, home, used_projects, used_projects_scope};

pub(super) struct Folder {
    root: String,
    pub(super) project: Project,
}

impl Folder {
    fn new(root: &Project, directory: &str) -> Self {
        let mut project = root.clone();
        if !same_directory(&root.directory, directory) {
            project.name = folder_name(directory);
            project.directory = directory.to_owned();
        }
        Self {
            root: root.directory.clone(),
            project,
        }
    }

    // A nested repository registered since the folder was picked takes precedence.
    fn current<'a>(&'a self, host: &'a dyn ProjectsHost, root: &'a Project) -> Option<&'a Project> {
        if root.id != self.project.id || !same_directory(&root.directory, &self.root) {
            return None;
        }
        if same_directory(&root.directory, &self.project.directory) {
            return Some(root);
        }
        if host
            .projects()
            .iter()
            .any(|p| same_directory(&p.directory, &self.project.directory))
        {
            return None;
        }
        Some(&self.project)
    }
}

fn entries(host: &dyn ProjectsHost) -> &[Folder] {
    host.project_state()
        .folders
        .get(&host.active_server())
        .map_or(&[], Vec::as_slice)
}

fn valid(root: &str, dir: &str) -> bool {
    !dir.is_empty() && contains(root, dir) && !dir.split(['/', '\\']).any(|s| matches!(s, "." | ".."))
}

pub(super) fn restore(host: &mut dyn ProjectsHost) {
    let Some(server) = host.live_server().filter(|_| host.persists()) else {
        return;
    };
    let scope = used_projects_scope(host, &server.base);
    let active = host.active_server();
    host.project_state_mut().folders.remove(&active);
    let Some(value) = host.storage_read_json(home::GLOBAL, "server") else {
        return;
    };
    let Some(rows) = value["projectFolders"].get(scope.as_str()).and_then(Value::as_array) else {
        return;
    };
    let mut folders = Vec::<Folder>::new();
    for row in rows {
        let (Some(id), Some(root), Some(dir)) = (row["id"].as_str(), row["root"].as_str(), row["directory"].as_str()) else {
            continue;
        };
        let Some(project) = host.project(id) else { continue };
        if same_directory(root, &project.directory)
            && valid(root, dir)
            && !folders.iter().any(|f| same_directory(&f.project.directory, dir))
        {
            folders.push(Folder::new(project, dir));
        }
    }
    let server = host.active_server();
    host.project_state_mut().folders.insert(server, folders);
}

fn save(host: &mut dyn ProjectsHost) {
    let Some(server) = host.live_server().filter(|_| host.persists()) else {
        return;
    };
    let scope = used_projects_scope(host, &server.base);
    let rows: Vec<_> = entries(host)
        .iter()
        .map(|f| {
            json!({
                "id": f.project.id, "root": f.root, "directory": f.project.directory,
            })
        })
        .collect();
    storage_update_host(host, home::GLOBAL, "server", |m| {
        if let Some(paths) = m.entry("projectFolders").or_insert_with(|| json!({})).as_object_mut() {
            paths.insert(scope, Value::Array(rows));
        }
    });
}

/// Only an explicit picker result creates an entry. Do not turn a second
/// checkout, a clone, or an ordinary session's current directory into one.
pub(super) fn remember(host: &mut dyn ProjectsHost, id: &str, dir: &str, checkout: &str) -> bool {
    let Some(root) = host.project(id) else { return false };
    if id == "global" || !same_directory(&root.directory, checkout) || !valid(checkout, dir) {
        return false;
    }
    let first = !entries(host)
        .iter()
        .any(|f| f.project.id == id && same_directory(&f.root, checkout));
    if first && same_directory(checkout, dir) {
        return false;
    }
    let previous = (first && host.project_state().used.iter().any(|v| v == id)).then(|| Folder::new(root, checkout));
    let picked = Folder::new(root, dir);
    let server = host.active_server();
    let folders = host.project_state_mut().folders.entry(server).or_default();
    folders.retain(|f| !same_directory(&f.project.directory, dir) && (f.project.id != id || same_directory(&f.root, checkout)));
    folders.extend(previous);
    folders.insert(0, picked);
    save(host);
    true
}

pub(super) fn forget(host: &mut dyn ProjectsHost, id: &str) {
    if !entries(host).iter().any(|f| f.project.id == id) {
        return;
    }
    let server = host.active_server();
    if let Some(folders) = host.project_state_mut().folders.get_mut(&server) {
        folders.retain(|f| f.project.id != id);
    }
    save(host);
}

pub fn first<'a>(host: &'a dyn ProjectsHost, root: &'a Project) -> &'a Project {
    entries(host).iter().find_map(|f| f.current(host, root)).unwrap_or(root)
}

/// Render the user's rows at their owner's place in the project's activity order.
pub fn rows(host: &dyn ProjectsHost) -> Vec<&Project> {
    let roots = used_projects(host);
    let folders = entries(host);
    if folders.is_empty() {
        return roots;
    }
    let mut result = Vec::new();
    for root in roots {
        let before = result.len();
        result.extend(folders.iter().filter_map(|f| f.current(host, root)));
        if result.len() == before {
            result.push(root);
        }
    }
    result
}

pub fn at<'a>(host: &'a dyn ProjectsHost, dir: &str) -> Option<&'a Project> {
    let f = entries(host).iter().find(|f| same_directory(&f.project.directory, dir))?;
    f.current(host, host.project(&f.project.id)?)
}

pub fn is_subfolder(host: &dyn ProjectsHost, project: &Project) -> bool {
    entries(host).iter().any(|f| {
        f.project.id == project.id
            && !same_directory(&f.root, &project.directory)
            && same_directory(&f.project.directory, &project.directory)
    })
}

/// Once folders share an ID, the closest opened directory owns the session.
/// Sessions in other checkouts still belong to the repository row.
pub fn matches(host: &dyn ProjectsHost, project: &Project, dir: &str) -> bool {
    let folders = entries(host);
    if !folders.iter().any(|f| f.project.id == project.id) {
        return true;
    }
    let Some(root) = host.project(&project.id) else { return true };
    let best = folders
        .iter()
        .filter(|f| f.project.id == project.id && contains(&f.project.directory, dir))
        .filter_map(|f| f.current(host, root))
        .max_by_key(|p| p.directory.len())
        .unwrap_or(root);
    same_directory(&best.directory, &project.directory)
}

/// Unlike closing a repository, removing a single row must not close other
/// folders' tabs or remove their shared project ID from the used list.
pub fn close(host: &mut dyn ProjectsHost, dir: &str, tx: &mut Tx) {
    let Some(project) = at(host, dir) else { return };
    tx.instant();
    let id = project.id.clone();
    let server = host.active_server();
    let selected = home::selection(host);
    if let Some(folders) = host.project_state_mut().folders.get_mut(&server) {
        folders.retain(|f| !same_directory(&f.project.directory, dir));
    }
    save(host);
    let next = host.project(&id).and_then(|root| {
        entries(host).iter().find_map(|f| f.current(host, root)).map(|p| p.directory.clone())
    });
    if next.is_none() {
        super::hide_project(host, &id, tx);
    }
    if selected.server.as_ref() == Some(&server) && selected.directory.as_deref().is_some_and(|d| same_directory(d, dir)) {
        // Stay in the remaining folder instead of showing the closed parent's sessions again.
        home::show(host, &server, next.as_deref());
    }
}
