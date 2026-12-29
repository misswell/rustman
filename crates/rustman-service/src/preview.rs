//! Preview and commit use the same parsed records. No request values leave the service.
use rustman_core::domain::collection::SavedRequest;
use rustman_core::domain::group::{Group, ImportedGroup};
use rustman_core::domain::request::{BodyType, FormFieldType};
use rustman_formats::import::ImportOutcome;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashSet;

use crate::{Service, ServiceError};

#[derive(Debug, Clone, Default, Serialize)]
pub struct ImportPreview {
    pub collections: Vec<String>,
    pub groups: usize,
    pub requests: usize,
    pub environments: usize,
    pub duplicates: usize,
    pub files_to_attach: usize,
    pub warnings: Vec<String>,
    pub name_conflicts: usize,
    pub id_conflicts: bool,
    pub duplicate_environments: usize,
}

fn fingerprint(
    r: &SavedRequest,
    collection: &str,
    folders: &[String],
) -> Result<[u8; 32], ServiceError> {
    let mut request = r.clone();
    request.id.clear();
    request.collection_id.clear();
    request.group_id = None;
    request.sort_order = 0;
    for row in request
        .headers
        .iter_mut()
        .chain(&mut request.params)
        .chain(&mut request.cookies)
    {
        row.id.clear();
    }
    for field in &mut request.form_data_fields {
        field.id.clear();
    }
    let bytes = serde_json::to_vec(&(collection, folders, request))
        .map_err(|_| ServiceError::Invalid("Cannot compare requests".into()))?;
    Ok(Sha256::digest(bytes).into())
}

#[derive(Default)]
struct Scan {
    seen: HashSet<[u8; 32]>,
    report: ImportPreview,
    skip: bool,
}
impl Scan {
    fn visit(
        &mut self,
        collection: &str,
        path: &mut Vec<String>,
        requests: &mut Vec<SavedRequest>,
        groups: &mut Vec<ImportedGroup>,
    ) -> Result<(), ServiceError> {
        let mut kept = Vec::with_capacity(requests.len());
        for r in requests.drain(..) {
            if !self.seen.insert(fingerprint(&r, collection, path)?) {
                self.report.duplicates += 1;
                if self.skip {
                    continue;
                }
            }
            self.report.requests += 1;
            self.report.files_to_attach += usize::from(r.body_type == BodyType::Binary)
                + r.form_data_fields
                    .iter()
                    .filter(|f| f.field_type == FormFieldType::File)
                    .count();
            kept.push(r);
        }
        *requests = kept;
        let mut retained = Vec::new();
        for mut g in groups.drain(..) {
            let empty = g.requests.is_empty() && g.groups.is_empty();
            path.push(g.name.clone());
            self.visit(collection, path, &mut g.requests, &mut g.groups)?;
            path.pop();
            if empty || !g.requests.is_empty() || !g.groups.is_empty() {
                self.report.groups += 1;
                retained.push(g);
            }
        }
        *groups = retained;
        Ok(())
    }
}

impl Service {
    pub fn preview_import(
        &self,
        outcome: &mut ImportOutcome,
        target: Option<&str>,
        skip_duplicates: bool,
    ) -> Result<ImportPreview, ServiceError> {
        let w = self.snapshot().workspace;
        let dest = target
            .map(|id| {
                w.collections
                    .iter()
                    .find(|c| c.id == id)
                    .ok_or_else(|| ServiceError::NotFound {
                        kind: "collection",
                        id: id.into(),
                    })
            })
            .transpose()?;
        let mut scan = Scan {
            skip: skip_duplicates,
            ..Scan::default()
        };
        for c in &w.collections {
            if !dest.map_or_else(
                || {
                    outcome
                        .collections
                        .iter()
                        .any(|ic| ic.collection.name == c.name)
                },
                |d| d.id == c.id,
            ) {
                continue;
            }
            for r in w.requests.iter().filter(|r| r.collection_id == c.id) {
                if let Some(groups) = Group::ancestors(&w.groups, r.group_id.as_deref(), &c.id) {
                    let path: Vec<_> = groups.iter().rev().map(|g| g.name.clone()).collect();
                    scan.seen.insert(fingerprint(r, &c.name, &path)?);
                }
            }
        }
        let mut kept = Vec::new();
        for mut c in outcome.collections.drain(..) {
            let name = dest.unwrap_or(&c.collection).name.as_str();
            scan.report.id_conflicts |=
                dest.is_none() && w.collections.iter().any(|old| old.id == c.collection.id);
            let empty = c.requests.is_empty() && c.groups.is_empty();
            scan.visit(name, &mut Vec::new(), &mut c.requests, &mut c.groups)?;
            if empty || !c.requests.is_empty() || !c.groups.is_empty() {
                if dest.is_none() {
                    scan.report.name_conflicts +=
                        usize::from(w.collections.iter().any(|old| old.name == name));
                    scan.report.collections.push(name.to_owned());
                }
                kept.push(c);
            }
        }
        outcome.collections = kept;
        let mut environments = Vec::new();
        for env in outcome.environments.drain(..) {
            if w.environments.iter().chain(&environments).any(|old| {
                old.name == env.name
                    && old.variables == env.variables
                    && old.secret_keys == env.secret_keys
            }) {
                scan.report.duplicate_environments += 1;
                if skip_duplicates {
                    continue;
                }
            }
            environments.push(env);
        }
        outcome.environments = environments;
        scan.report.environments = outcome.environments.len();
        scan.report.warnings.clone_from(&outcome.warnings);
        Ok(scan.report)
    }
}
