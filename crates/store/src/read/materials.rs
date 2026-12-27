use super::ReadGit;
use crate::{ArtifactStore, Blob};
use anyhow::{Context, Result, ensure};
use meteg_runtime::Rejection;
use rusqlite::{Connection, OptionalExtension, Row};
use serde_json::{Value, json};
use std::path::PathBuf;

pub(super) enum Projection {
    Data(Value),
    Project(Value, PathBuf),
    Run(Value, Vec<Blob>),
    Log(Value, Vec<Blob>),
    Artifact(Value, Blob),
    Diff {
        body: Value,
        dir: PathBuf,
        base: String,
        head: String,
    },
}

pub(super) fn blob(row: &Row<'_>) -> rusqlite::Result<Blob> {
    Ok(Blob {
        relative_path: row.get("relative_path")?,
        digest: row.get("digest")?,
        bytes: row.get("bytes")?,
    })
}

// Never expose raw context, prompts, answers, credentials or tool arguments
// through the generic artifact endpoint. The UI gets only declared previews.
pub(super) fn artifact(conn: &Connection, id: &str) -> Result<Option<Projection>> {
    Ok(conn
        .query_row(
            "SELECT run_id,kind,relative_path,digest,bytes FROM artifacts WHERE artifact_id=?
           AND kind IN ('check_receipt','report','patch','manifest','evidence')",
            [id],
            |row| {
                let file = blob(row)?;
                let run: String = row.get(0)?;
                let kind: String = row.get(1)?;
                Ok(Projection::Artifact(
                    json!({"artifact_id":id,"run_id":run,"kind":kind,
                "digest":file.digest,"bytes":file.bytes.to_string()}),
                    file,
                ))
            },
        )
        .optional()?)
}

// Producers are required to redact before publication. Also suppress whole
// lines with credential markers or absolute paths in free-form previews.
pub(super) fn public_text(raw: &str) -> String {
    let mut pem = false;
    let mut result = String::new();
    for line in raw.split_inclusive('\n') {
        let lower = line.to_ascii_lowercase();
        if lower.contains("-----begin ") {
            pem = true;
        }
        let sensitive = pem
            || [
                "authorization",
                "bearer ",
                "password",
                "secret",
                "api_key",
                "api-key",
                "apikey",
                "cookie",
                "token=",
                "token:",
                "\"token\"",
                "access_token",
                "ghp_",
                "x-meteg-session",
                "x-csrf-token",
                "~/",
            ]
            .iter()
            .any(|s| lower.contains(s))
            || lower
                .trim_start_matches(['+', '-'])
                .split([' ', '\t', '\'', '"', '=', ':', '(', '[', ','])
                .any(|piece| piece.starts_with(['/', '\\']) || piece.starts_with("sk-"));
        if sensitive {
            result.push_str("[REDACTED]");
            if line.ends_with('\n') {
                result.push('\n');
            }
        } else {
            result.push_str(line);
        }
        if lower.contains("-----end ") {
            pem = false;
        }
    }
    result
}

// A short text report is the common case. For structured evidence allow only
// the decision and its pinned inputs. Never fall back to raw provider JSON.
fn preview(mut data: Value) -> (String, bool) {
    if let Value::String(text) = data {
        return (text, false);
    }
    let Some(fields) = data.as_object_mut() else {
        return (String::new(), true);
    };
    for name in ["text", "patch", "summary"] {
        if let Some(Value::String(text)) = fields.get(name) {
            return (text.clone(), fields.len() > 1);
        }
    }
    let omitted = retain_receipt_fields(fields);
    (data.to_string(), omitted)
}

fn retain_receipt_fields(fields: &mut serde_json::Map<String, Value>) -> bool {
    let mut omitted = false;
    fields.retain(|key, value| {
        if key == "review"
            && let Some(nested) = value.as_object_mut()
        {
            omitted |= retain_receipt_fields(nested);
            return true;
        }
        let keep = matches!(
            key.as_str(),
            "run_id"
                | "issuer_kind"
                | "issuer_id"
                | "verdict"
                | "check_id"
                | "generation"
                | "approval_round"
                | "reason"
                | "candidate_id"
                | "policy_id"
                | "manifest_digest"
                | "environment_digest"
                | "head_sha"
                | "report_id"
                | "command_id"
                | "created_ms"
        ) && !value.is_object()
            && !value.is_array();
        omitted |= !keep;
        keep
    });
    omitted
}

fn field(store: &ArtifactStore, file: &Blob, name: &str) -> Result<String> {
    let data: Value = serde_json::from_slice(&store.read(file)?)?;
    let value = data[name]
        .as_str()
        .or_else(|| data.as_str())
        .context("missing text")?;
    Ok(public_text(value))
}

impl Projection {
    pub(super) fn materialize(self, store: &ArtifactStore, git: &impl ReadGit) -> Result<Value> {
        match self {
            Self::Data(value) => Ok(value),
            Self::Project(mut body, dir) => {
                let (branch, sha) = git.base(&dir).map_err(|_| Rejection::BaseChanged)?;
                body["base_ref"] = branch.into();
                body["base_sha"] = sha.into();
                Ok(body)
            }
            Self::Run(mut body, questions) => {
                for (i, file) in questions.iter().enumerate() {
                    let prompt = field(store, file, "prompt")?;
                    ensure!(!prompt.is_empty(), "empty question");
                    body["pending_inputs"][i]["prompt"] = prompt.into();
                }
                Ok(body)
            }
            Self::Log(mut body, chunks) => {
                for (i, file) in chunks.iter().enumerate() {
                    body["items"][i]["text"] = field(store, file, "text")?.into();
                }
                Ok(body)
            }
            Self::Artifact(mut body, file) => {
                const LIMIT: usize = 64 * 1024;
                let data: Value = serde_json::from_slice(&store.read(&file)?)?;
                let (preview, omitted) = preview(data);
                let end = preview.floor_char_boundary(LIMIT.min(preview.len()));
                let visible = public_text(&preview[..end]);
                body["truncated"] =
                    (omitted || end < preview.len() || visible != preview[..end]).into();
                body["preview"] = visible.into();
                Ok(body)
            }
            Self::Diff {
                mut body,
                dir,
                base,
                head,
            } => {
                let (patch, cut) = git
                    .diff(&dir, &base, &head)
                    .map_err(|_| Rejection::InvalidState)?;
                let visible = public_text(&patch);
                body["truncated"] = (cut || patch != visible).into();
                body["patch"] = visible.into();
                Ok(body)
            }
        }
    }
}
