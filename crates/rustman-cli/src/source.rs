use std::collections::hash_map::Entry;
use std::path::{Path, PathBuf};

use rustman_core::domain::environment::AppEnvironment;
use rustman_core::domain::group::ImportedCollection;
use rustman_core::domain::model::Scripts;
use rustman_core::store::{SessionStore, Workspace, WorkspaceStore};
use rustman_core::variables::Variables;
use rustman_formats::import::{FormatRegistry, ImportOutcome};
use rustman_service::ServiceSettings;
use rustman_store::{SqliteStore, open_app_data, open_read_only};
use serde::Deserialize;

use crate::args::RunOptions;

/// The collections to run and the environment to run them with.
pub(crate) struct Loaded {
    pub(crate) collections: Vec<ImportedCollection>,
    /// The app's global scripts, for a collection saved in the app.
    pub(crate) global: Scripts,
    /// The selected environment, or an empty one, with the `--var`s set and
    /// a file's own variables, like a Postman collection's, under both. It
    /// lives for the whole run, so what one request's scripts set, the next
    /// one reads.
    pub(crate) env: AppEnvironment,
    /// `--var` values, above the environment and below request-local values.
    pub(crate) overrides: Variables,
    /// Saved globals, below collection and environment scope.
    pub(crate) globals: Variables,
    pub(crate) local_settings: ServiceSettings,
    pub(crate) cookies_json: Option<String>,
    pub(crate) data_dir: PathBuf,
}

pub(crate) fn load(options: &RunOptions) -> Result<Loaded, String> {
    let file = Path::new(&options.source);
    let from_file = file.is_file();
    let data_dir = data_dir(options);
    let (saved, local_settings, cookies_json) = if !from_file || options.env.is_some() {
        let (workspace, global, globals, settings, cookies_json) = saved_data(&data_dir)?;
        (Some((workspace, global, globals)), settings, cookies_json)
    } else {
        // A collection file can run without a saved workspace.
        let (settings, cookies_json) = open_read_only(&data_dir)
            .ok()
            .map(SqliteStore::from_connection)
            .map(|store| {
                (
                    ServiceSettings::load_session(&store).unwrap_or_default(),
                    saved_cookie_json(&store),
                )
            })
            .unwrap_or_default();
        (None, settings, cookies_json)
    };
    let workspace = saved.as_ref().map(|(ws, _, _)| ws);
    let (outcome, global, globals) = match &saved {
        Some((ws, global, globals)) if !from_file => (
            vec![saved_collection(ws, &options.source)?].into(),
            global.clone(),
            globals.clone(),
        ),
        _ => (imported(file)?, Scripts::default(), Variables::default()),
    };
    let mut env = match (&options.env, &options.env_file, workspace) {
        (Some(name), _, Some(ws)) => saved_env(ws, name)?,
        (None, None, Some(ws)) => ws
            .environments
            .iter()
            .find(|environment| environment.is_active)
            .cloned()
            .unwrap_or_else(empty_environment),
        (_, Some(file), _) => imported_environment(file)?,
        _ => empty_environment(),
    };
    for defaults in outcome.environments {
        for (key, value) in defaults.variables {
            if let Entry::Vacant(entry) = env.variables.entry(key) {
                if defaults.secret_keys.contains(entry.key()) {
                    env.secret_keys.insert(entry.key().clone());
                }
                entry.insert(value);
            }
        }
    }
    let overrides = Variables::from_pairs(options.vars.iter().cloned());
    Ok(Loaded {
        collections: outcome.collections,
        global,
        env,
        overrides,
        globals,
        local_settings,
        cookies_json,
        data_dir,
    })
}

fn empty_environment() -> AppEnvironment {
    AppEnvironment {
        id: "rustman-cli".to_owned(),
        name: "rustman-cli".to_owned(),
        variables: Default::default(),
        secret_keys: Default::default(),
        is_active: true,
    }
}

fn data_dir(options: &RunOptions) -> PathBuf {
    options.data_dir.clone().unwrap_or_else(|| {
        dirs::data_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("rustman")
    })
}

/// The app's saved workspace and global scripts. A directory without the
/// app's database is an error rather than a new, empty one.
fn saved_data(
    data_dir: &Path,
) -> Result<
    (
        Workspace,
        Scripts,
        Variables,
        ServiceSettings,
        Option<String>,
    ),
    String,
> {
    /// The session fields that hold the global scripts.
    #[derive(Deserialize)]
    struct Session {
        #[serde(default)]
        global_pre_request_script: String,
        #[serde(default)]
        global_test_script: String,
        #[serde(default)]
        global_variables_text: String,
        #[serde(default)]
        http_cookies_json: Option<String>,
    }
    if !data_dir.join("rustman.db").is_file() {
        return Err(format!(
            "no saved Rustman/RustmanX data in {}; pass --data-dir, or a collection file",
            data_dir.display()
        ));
    }
    let data = open_app_data(data_dir).map_err(|e| e.to_string())?;
    let store = SqliteStore::from_connection(data.conn);
    let workspace = store.load_workspace().map_err(|e| e.to_string())?;
    let (global, globals, cookies_json) = match store.load_session::<Session>() {
        Ok(Some(session)) => {
            let (globals, errors) = Variables::parse_lines(&session.global_variables_text);
            if !errors.is_empty() {
                return Err(format!("saved global variables: {}", errors.join("; ")));
            }
            (
                Scripts {
                    pre_request: session.global_pre_request_script,
                    test: session.global_test_script,
                },
                globals,
                session.http_cookies_json,
            )
        }
        Ok(None) => (Scripts::default(), Variables::default(), None),
        Err(e) => {
            eprintln!("rustman-cli: running without the app's global scripts: {e}");
            (Scripts::default(), Variables::default(), None)
        }
    };
    let settings = ServiceSettings::load_session(&store).unwrap_or_default();
    Ok((workspace, global, globals, settings, cookies_json))
}

fn saved_cookie_json(store: &impl SessionStore) -> Option<String> {
    store
        .load_session::<serde_json::Value>()
        .ok()
        .flatten()
        .and_then(|session| {
            session
                .get("http_cookies_json")?
                .as_str()
                .map(str::to_owned)
        })
}

/// Saves cookies received during a CLI run only when this process can take
/// the data-directory writer. `false` means there is no saved workspace or
/// the GUI/another writer owns it.
pub(crate) fn persist_cookie_jar(data_dir: &Path, cookie_json: &str) -> Result<bool, String> {
    if !data_dir.join("rustman.db").is_file() {
        return Ok(false);
    }
    let data = open_app_data(data_dir).map_err(|error| error.to_string())?;
    if data.read_only.is_some() {
        return Ok(false);
    }
    let mut store = SqliteStore::from_connection(data.conn);
    let mut session = store
        .load_session::<serde_json::Value>()
        .map_err(|error| error.to_string())?
        .unwrap_or_else(|| serde_json::json!({}));
    let object = session
        .as_object_mut()
        .ok_or_else(|| "the saved session isn't a JSON object".to_owned())?;
    object.insert(
        "http_cookies_json".to_owned(),
        serde_json::Value::String(cookie_json.to_owned()),
    );
    store
        .save_session(&session)
        .map_err(|error| error.to_string())?;
    Ok(true)
}

fn saved_collection(ws: &Workspace, name: &str) -> Result<ImportedCollection, String> {
    let collection = unique(&ws.collections, name, |c| (&c.id, &c.name), "collection")?;
    let requests: Vec<_> = ws
        .requests
        .iter()
        .filter(|r| r.collection_id == collection.id)
        .cloned()
        .collect();
    Ok(ImportedCollection::from_parts(
        collection.clone(),
        &ws.groups,
        &requests,
    ))
}

fn saved_env(ws: &Workspace, name: &str) -> Result<AppEnvironment, String> {
    unique(&ws.environments, name, |e| (&e.id, &e.name), "environment").cloned()
}

/// The one item whose id or name is `wanted`.
fn unique<'a, T>(
    items: &'a [T],
    wanted: &str,
    id_and_name: impl Fn(&T) -> (&String, &String),
    what: &str,
) -> Result<&'a T, String> {
    let mut matches = items.iter().filter(|item| {
        let (id, name) = id_and_name(item);
        id == wanted || name == wanted
    });
    match (matches.next(), matches.next()) {
        (Some(item), None) => Ok(item),
        (None, _) => Err(format!("no saved {what} is called '{wanted}'")),
        (Some(_), Some(_)) => Err(format!(
            "more than one saved {what} is called '{wanted}'; use its id"
        )),
    }
}

fn imported(file: &Path) -> Result<ImportOutcome, String> {
    let (format, outcome) = import_file(file)?;
    if format == "Postman environment" {
        return Err(format!(
            "{} is a Postman environment, not a collection; use --env-file",
            file.display()
        ));
    }
    Ok(outcome)
}

fn imported_environment(file: &Path) -> Result<AppEnvironment, String> {
    let (format, mut outcome) = import_file(file)?;
    if format != "Postman environment"
        || outcome.environments.len() != 1
        || !outcome.collections.is_empty()
    {
        return Err(format!(
            "{} is not a standalone Postman environment",
            file.display()
        ));
    }
    outcome
        .environments
        .pop()
        .ok_or_else(|| format!("{} contains no environment", file.display()))
}

fn import_file(file: &Path) -> Result<(&'static str, ImportOutcome), String> {
    let text = std::fs::read_to_string(file)
        .map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    let (format, outcome) = FormatRegistry::standard()
        .import_with_format(&text)
        .map_err(|e| format!("{}: {e}", file.display()))?;
    if let Some(report) = &outcome.postman_report {
        eprintln!("rustman-cli: {}: {}", file.display(), report.summary());
    }
    for warning in &outcome.warnings {
        eprintln!("rustman-cli: {}: {warning}", file.display());
    }
    Ok((format, outcome))
}
