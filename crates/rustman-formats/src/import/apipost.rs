//! `ApiPost` project exports and flat v7 collection / v8 recently saved records.
use std::collections::{BTreeMap, HashMap, HashSet};

use rustman_core::domain::collection::{Collection, SavedRequest};
use rustman_core::domain::group::{Group, ImportedCollection};
use rustman_core::domain::request::{AuthType, BodyType, FormField, FormFieldType, KeyValue};
use serde_json::Value;

use super::{Confidence, ImportOutcome, Importer};

pub(super) struct ApiPost;
impl Importer for ApiPost {
    fn name(&self) -> &'static str {
        "ApiPost"
    }
    fn sniff(&self, head: &str) -> Confidence {
        if head.contains("\"target_type\"") || head.contains("\"apipost\"") {
            Confidence::Possible
        } else {
            Confidence::No
        }
    }
    fn import(&self, text: &str) -> Result<ImportOutcome, String> {
        import(text)
    }
}

fn string(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn id(v: &Value) -> String {
    if v.is_number() || v.is_boolean() {
        v.to_string()
    } else {
        string(v).to_owned()
    }
}

fn records(v: &Value) -> Option<&Vec<Value>> {
    v.as_array().or_else(|| {
        [
            "apis",
            "collection",
            "lately_save",
            "target_list",
            "targets",
            "list",
            "children",
        ]
        .iter()
        .find_map(|k| v[k].as_array())
    })
}

struct Row<'a> {
    item: &'a Value,
    parent: String,
    key: String,
}

fn flatten<'a>(nodes: &'a [Value], parent: &str, out: &mut Vec<Row<'a>>) {
    for item in nodes {
        let mut key = id(&item["target_id"]);
        if key.is_empty() {
            key = format!("#{}", out.len());
        }
        let parent = if parent.is_empty() {
            id(&item["parent_id"])
        } else {
            parent.to_owned()
        };
        out.push(Row {
            item,
            parent,
            key: key.clone(),
        });
        if let Some(children) = item["children"].as_array() {
            flatten(children, &key, out);
        }
    }
}

pub fn import(text: &str) -> Result<ImportOutcome, String> {
    let root: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|_| "Invalid ApiPost JSON")?;
    let doc = ["/data", "/project", "/lately"]
        .into_iter()
        .filter_map(|p| root.pointer(p))
        .find(|v| records(v).is_some())
        .unwrap_or(&root);
    let mut rows = Vec::new();
    flatten(
        records(doc).ok_or("Missing ApiPost records")?,
        "",
        &mut rows,
    );
    if !rows.iter().any(|r| r.item.get("target_type").is_some()) {
        return Err("Missing ApiPost target_type".into());
    }
    let mut projects = BTreeMap::new();
    let mut outcome = ImportOutcome {
        environments: environments(doc),
        ..ImportOutcome::default()
    };
    if doc.pointer("/project/details/request").is_some()
        || doc.pointer("/project/details/script").is_some()
    {
        outcome.warnings.push(
            "Review project defaults. Shared parameters and scripts are not imported.".into(),
        );
    }
    let mut deleted = 0;
    for row in rows {
        if id(&row.item["status"]) == "-1"
            || matches!(id(&row.item["is_deleted"]).as_str(), "1" | "true")
            || row.item["is_deleted"] == true
        {
            deleted += 1;
            continue;
        }
        projects
            .entry(id(&row.item["project_id"]))
            .or_insert_with(Vec::new)
            .push(row);
    }
    if deleted > 0 {
        outcome
            .warnings
            .push(format!("Skipped {deleted} deleted records"));
    }
    let multiple = projects.len() > 1;
    for (index, (project, rows)) in projects.into_iter().enumerate() {
        let project_info = doc["user_projects"]
            .as_array()
            .and_then(|a| a.iter().find(|p| id(&p["project_id"]) == project));
        let name = [
            project_info.map(|p| &p["name"]),
            doc.pointer("/project/name"),
            doc.get("project_name"),
            doc.get("name"),
            root.pointer("/project/name"),
        ]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .find(|s| !s.trim().is_empty());
        let name = name.map_or_else(
            || {
                if multiple {
                    format!("ApiPost {}", index + 1)
                } else {
                    "ApiPost".into()
                }
            },
            str::to_owned,
        );
        let c = Collection::new(name);
        add_project(c, &rows, &mut outcome)?;
    }
    if outcome.collections.is_empty() {
        return Err("No usable ApiPost folders or HTTP requests".into());
    }
    Ok(outcome)
}

fn environments(doc: &Value) -> Vec<rustman_core::domain::environment::AppEnvironment> {
    doc["envs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|env| {
            let name = env["name"].as_str()?;
            let mut variables = HashMap::new();
            let mut secret_keys = std::collections::BTreeSet::new();
            let mut add = |key: &str, row: &Value| {
                if key.is_empty()
                    || row["is_checked"] == false
                    || matches!(id(&row["is_checked"]).as_str(), "-1" | "0")
                {
                    return;
                }
                if row["is_secret"] == true
                    || id(&row["is_secret"]) == "1"
                    || row["type"] == "secret"
                    || rustman_core::secrets::is_credential_name(key)
                {
                    secret_keys.insert(key.to_owned());
                }
                variables.insert(key.to_owned(), id(row.get("value").unwrap_or(row)));
            };
            if let Some(map) = env["list"].as_object() {
                for (key, row) in map {
                    add(key, row);
                }
            } else if let Some(rows) = env["list"].as_array() {
                for row in rows {
                    add(string(&row["key"]), row);
                }
            }
            let base = string(&env["pre_url"]);
            if !base.is_empty() {
                variables
                    .entry("pre_url".into())
                    .or_insert_with(|| base.into());
            }
            Some(rustman_core::domain::environment::AppEnvironment {
                id: uuid::Uuid::new_v4().to_string(),
                name: name.into(),
                variables,
                secret_keys,
                is_active: false,
            })
        })
        .collect()
}

fn add_project(c: Collection, rows: &[Row<'_>], outcome: &mut ImportOutcome) -> Result<(), String> {
    let mut groups = HashMap::new();
    for r in rows {
        if string(&r.item["target_type"]) == "folder" {
            let group = Group::new(
                c.id.clone(),
                true,
                string(&r.item["name"]).to_owned(),
                r.item["sort"].as_i64().unwrap_or(0),
            );
            if groups.insert(r.key.clone(), group).is_some() {
                return Err("Duplicate ApiPost folder ID".into());
            }
        }
    }
    let mut requests = Vec::new();
    for (n, r) in rows.iter().enumerate() {
        let parent = groups.get(&r.parent).map(|g| g.id.clone());
        if parent.is_none() && !matches!(r.parent.as_str(), "" | "0" | "-1") {
            outcome
                .warnings
                .push(format!("Record {}: missing parent, placed at root", n + 1));
        }
        match string(&r.item["target_type"]) {
            "folder" => {
                if let Some(g) = groups.get_mut(&r.key)
                    && let Some(p) = parent
                {
                    g.parent_id = p;
                    g.parent_is_collection = false;
                }
            }
            "api" | "http" => match request(r.item, &c.id, parent, &mut outcome.warnings, n + 1) {
                Some(req) => requests.push(req),
                None => outcome
                    .warnings
                    .push(format!("Record {}: skipped invalid URL or method", n + 1)),
            },
            _ => outcome
                .warnings
                .push(format!("Record {}: skipped unsupported target", n + 1)),
        }
    }
    let mut groups: Vec<_> = groups.into_values().collect();
    // Flat input can encode a cycle or an arbitrarily deep tree.
    let links: HashMap<_, _> = groups.iter().map(|g| (&g.id, &g.parent_id)).collect();
    for g in &groups {
        let mut p = &g.id;
        let mut seen = HashSet::new();
        while let Some(next) = links.get(p) {
            if !seen.insert(p) || seen.len() > 48 {
                return Err("Cyclic or too deeply nested ApiPost folders".into());
            }
            p = next;
        }
    }
    groups.sort_by(|a, b| (&a.sort_order, &a.name).cmp(&(&b.sort_order, &b.name)));
    requests.sort_by_key(|r| r.sort_order);
    if !requests.is_empty() || !groups.is_empty() {
        outcome
            .collections
            .push(ImportedCollection::from_parts(c, &groups, &requests));
    }
    Ok(())
}

fn fields(v: &Value) -> impl Iterator<Item = (&Value, KeyValue)> {
    v["parameter"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let key = string(&p["key"]).to_owned();
            if key.is_empty() {
                return None;
            }
            Some((
                p,
                KeyValue {
                    key,
                    value: id(&p["value"]),
                    enabled: !matches!(id(&p["is_checked"]).as_str(), "-1" | "0")
                        && p["is_checked"] != false,
                    ..KeyValue::new_empty()
                },
            ))
        })
}
fn filename(s: &str) -> String {
    s.rsplit(['/', '\\']).next().unwrap_or_default().to_owned()
}

fn request(
    item: &Value,
    collection: &str,
    group: Option<String>,
    warnings: &mut Vec<String>,
    n: usize,
) -> Option<SavedRequest> {
    let r = &item["request"];
    let raw = [&item["url"], &r["url"]]
        .into_iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .find(|s| !s.is_empty())?;
    let url = if raw.starts_with("localhost:") || raw.starts_with("127.0.0.1:") {
        format!("http://{raw}")
    } else {
        raw.to_owned()
    };
    if !url.starts_with("{{")
        && !url.starts_with('/')
        && !["https://", "http://"].iter().any(|prefix| {
            url.strip_prefix(prefix).is_some_and(|s| {
                !s.is_empty() && !s.starts_with('/') && !s.contains(char::is_whitespace)
            })
        })
    {
        return None;
    }
    let method = string(&item["method"]).parse().ok()?;
    let name = match string(&item["name"]).trim() {
        "" | "未命名接口" | "新建接口" => {
            let action = url
                .split(['?', '#'])
                .next()
                .and_then(|p| p.trim_end_matches('/').rsplit('/').next())
                .filter(|s| {
                    !s.is_empty()
                        && s.len() <= 28
                        && s.chars()
                            .all(|c| c.is_alphabetic() || matches!(c, '-' | '_'))
                });
            action.map_or_else(
                || format!("{method} · Request {n}"),
                |a| format!("{method} · {a}"),
            )
        }
        s => s.to_owned(),
    };
    let mut req = SavedRequest::new_in_group(
        collection.into(),
        group,
        name,
        item["sort"].as_i64().unwrap_or(0),
    );
    req.method = method;
    req.headers = fields(&r["header"]).map(|(_, p)| p).collect();
    req.cookies = fields(&r["cookie"]).map(|(_, p)| p).collect();
    req.params = fields(&r["query"]).map(|(_, p)| p).collect();
    req.url = if !req.params.is_empty() {
        let mut from_url = rustman_core::domain::request::sync_params_from_url(&url, &[]);
        from_url.retain(|p| !req.params.iter().any(|q| q.key == p.key));
        req.params.extend(from_url);
        rustman_core::domain::request::sync_url_from_params(&url, &[])
    } else {
        url
    };
    let auth = &r["auth"];
    match string(&auth["type"]) {
        "bearer" => {
            req.auth_type = AuthType::Bearer;
            req.bearer_token = string(&auth["bearer"]["key"]).into();
        }
        "basic" => {
            req.auth_type = AuthType::Basic;
            req.basic_user = string(&auth["basic"]["username"]).into();
            req.basic_pass = string(&auth["basic"]["password"]).into();
        }
        "" | "noauth" | "none" => (),
        _ => warnings.push(format!(
            "Record {n}: check unsupported or inherited authentication"
        )),
    }
    if ["pre_tasks", "post_tasks"]
        .iter()
        .any(|k| r[k].as_array().is_some_and(|a| !a.is_empty()))
        || r["event"]
            .as_object()
            .is_some_and(|e| e.values().any(|v| !string(v).is_empty()))
    {
        warnings.push(format!("Record {n}: scripts and tasks skipped"));
    }
    body_into(&mut req, &r["body"], warnings, n);
    Some(req)
}

fn body_into(req: &mut SavedRequest, body: &Value, warnings: &mut Vec<String>, n: usize) {
    let mode = string(&body["mode"]);
    req.body_type = match mode {
        "none" | "" => BodyType::None,
        "binary" => {
            req.body = filename(string(&body["binary"]["file_name"]));
            BodyType::Binary
        }
        "form-data" | "formdata" | "urlencoded" | "x-www-form-urlencoded" => {
            req.form_data_fields = fields(body)
                .map(|(p, row)| {
                    let file = ["type", "field_type"]
                        .iter()
                        .any(|k| string(&p[k]).eq_ignore_ascii_case("file"));
                    FormField {
                        id: row.id,
                        key: row.key,
                        value: if file { String::new() } else { row.value },
                        enabled: row.enabled,
                        field_type: if file {
                            FormFieldType::File
                        } else {
                            FormFieldType::Text
                        },
                        file_name: file.then(|| filename(string(&p["filename"]))),
                        file_data: None,
                        mime_type: p["contentType"].as_str().map(str::to_owned),
                    }
                })
                .collect();
            req.force_multipart = mode.starts_with("form");
            if req.force_multipart {
                BodyType::FormData
            } else {
                BodyType::UrlEncoded
            }
        }
        _ => {
            req.body = string(&body["raw"]).into();
            match mode {
                "json" => BodyType::Json,
                "xml" => BodyType::Xml,
                "html" => BodyType::Html,
                "text" | "raw" => BodyType::Text,
                _ => {
                    warnings.push(format!("Record {n}: check unsupported body format"));
                    BodyType::Text
                }
            }
        }
    };
}
