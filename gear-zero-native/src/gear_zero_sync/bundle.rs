//! Bundled upload: the files the cloud lacks, back to back in a few bundles,
//! sent as resumable chunks instead of one URL request and PUT per file.
//!
//! A bundle carries no paths or headers: the server splits it by the sizes in
//! the manifest it already holds and verifies every file's sha256.
use super::*;
use futures::StreamExt;
use project::io;
use std::collections::HashSet;
use workflow::phase;

const DEFAULT_BUNDLE_BYTES: u64 = 64 * 1024 * 1024;
const PARALLEL_CHUNKS: usize = 4;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Bundle {
    pub indices: Vec<usize>,
    pub size: u64,
    pub sha256: String,
    pub encoding: String,
}

/// Where the frozen bytes of one manifest entry live inside the operation.
pub(super) fn snapshot_file(op: &Path, file: &Value) -> Result<PathBuf> {
    let path = text(file, "path")?;
    project::safe(path)?;
    Ok(if file["kind"] == "source" {
        op.join("merged").join(path)
    } else if file["kind"] == "reference" {
        op.join("reference").join(path)
    } else {
        op.join("playable").join(path)
    })
}

/// Manifest order, minus what the cloud reuses, cut at `limit` raw bytes or
/// `max_files` files. A single larger file travels alone, and nothing joins it:
/// the server refuses a multi-file bundle over the limit, even by empty files.
pub(super) fn group(
    files: &[Value],
    reusable: &HashSet<usize>,
    limit: u64,
    max_files: usize,
) -> Vec<Vec<usize>> {
    let mut groups: Vec<Vec<usize>> = vec![];
    let mut size = 0;
    for (index, file) in files.iter().enumerate() {
        if reusable.contains(&index) {
            continue;
        }
        let bytes = file["size"].as_u64().unwrap_or(0);
        match groups.last_mut() {
            Some(last) if last.len() < max_files.max(1) && size + bytes <= limit => {
                last.push(index)
            }
            _ => {
                groups.push(vec![index]);
                size = 0;
            }
        }
        size += bytes;
    }
    groups
}

struct Hashing<W> {
    inner: W,
    hasher: sha2::Sha256,
    written: u64,
}

impl<W: std::io::Write> std::io::Write for Hashing<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        use sha2::Digest;
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        self.written += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// Append each file's frozen bytes, re-checked against the manifest first.
fn copy_files(
    op: &Path,
    files: &[Value],
    indices: &[usize],
    sink: &mut dyn std::io::Write,
) -> Result<u64> {
    let mut raw = 0;
    for &index in indices {
        let file = &files[index];
        let data = std::fs::read(snapshot_file(op, file)?).map_err(io)?;
        if project::digest(&data) != text(file, "sha256")? {
            return Err(fail("SNAPSHOT_CHANGED", "上传快照已变化。"));
        }
        sink.write_all(&data).map_err(io)?;
        raw += data.len() as u64;
    }
    Ok(raw)
}

/// Write one bundle file, gzip unless that would not shrink it.
fn pack(
    op: &Path,
    files: &[Value],
    indices: &[usize],
    target: &Path,
    gzip: bool,
) -> Result<Bundle> {
    use sha2::Digest;
    use std::io::Write;
    // A packer orphaned by an aborted task may still run; never share its file.
    let temp = target.with_extension(format!("{}.tmp", uuid::Uuid::new_v4().simple()));
    let write = |gzip: bool| -> Result<(u64, Bundle)> {
        let mut out = Hashing {
            inner: std::io::BufWriter::new(std::fs::File::create(&temp).map_err(io)?),
            hasher: sha2::Sha256::new(),
            written: 0,
        };
        let raw = if gzip {
            let mut encoder = flate2::write::GzEncoder::new(&mut out, flate2::Compression::fast());
            let raw = copy_files(op, files, indices, &mut encoder)?;
            encoder.finish().map_err(io)?;
            raw
        } else {
            copy_files(op, files, indices, &mut out)?
        };
        out.flush().map_err(io)?;
        out.inner
            .into_inner()
            .map_err(|e| io(e.into_error()))?
            .sync_all()
            .map_err(io)?;
        Ok((
            raw,
            Bundle {
                indices: indices.to_vec(),
                size: out.written,
                sha256: crate::node_runtime::lower_hex(&out.hasher.finalize()),
                encoding: if gzip { "gzip" } else { "identity" }.into(),
            },
        ))
    };
    let (raw, mut bundle) = write(gzip)?;
    // Already-compressed assets (PNG, JPEG, packed Web builds) gain nothing.
    if gzip && bundle.size >= raw {
        bundle = write(false)?.1;
    }
    std::fs::rename(&temp, target).map_err(io)?;
    Ok(bundle)
}

impl Router {
    pub(super) async fn upload_bundled(
        &self,
        dir: &Path,
        state: &mut State,
        op: &Path,
        manifest: &Value,
        current: &Value,
    ) -> Result<()> {
        let server = state.server.clone();
        let job = state.server_job.clone().unwrap();
        let files = manifest["files"]
            .as_array()
            .ok_or_else(|| fail("MANIFEST", "上传清单损坏。"))?
            .clone();
        let chunk_bytes = current["bundle"]["chunkBytes"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or_else(|| fail("MANIFEST", "云端未提供分块大小。"))?
            as usize;
        // Keyed by job: a replaced import (new screenshot, failed job) has a new
        // manifest and new reusable set, so it must never inherit this plan.
        let folder = op.join("bundles").join(&job);
        let plan_path = folder.join("plan.json");
        // The plan and its bytes survive restarts, so a resumed upload sends
        // exactly the chunks the server already acknowledged a part of.
        let plan: Vec<Bundle> = if plan_path.exists() {
            load(&plan_path)?
        } else {
            let reusable: HashSet<usize> = current["reusable"]
                .as_array()
                .map(|r| {
                    r.iter()
                        .filter_map(|i| i.as_u64().map(|i| i as usize))
                        .collect()
                })
                .unwrap_or_default();
            let limit = current["bundle"]["maxBytes"]
                .as_u64()
                .unwrap_or(DEFAULT_BUNDLE_BYTES);
            let max_files = current["bundle"]["maxFiles"]
                .as_u64()
                .map_or(usize::MAX, |n| n as usize);
            let gzip = current["bundle"]["encodings"]
                .as_array()
                .is_some_and(|e| e.iter().any(|e| e == "gzip"));
            let groups = group(&files, &reusable, limit, max_files);
            phase(dir, state, "uploading", "打包需要上传的文件")?;
            // Earlier jobs' bundles in this operation are dead weight now.
            let _ = std::fs::remove_dir_all(op.join("bundles"));
            std::fs::create_dir_all(&folder).map_err(io)?;
            let (op, folder, files) = (op.to_owned(), folder.clone(), files.clone());
            let plan = tokio::task::spawn_blocking(move || {
                groups
                    .iter()
                    .enumerate()
                    .map(|(b, indices)| {
                        pack(&op, &files, indices, &folder.join(format!("{b}.bin")), gzip)
                    })
                    .collect::<Result<Vec<_>>>()
            })
            .await
            .map_err(|_| fail("COMPRESSION_FAILED", "打包任务中断，请重试上传。"))??;
            save(&plan_path, &plan)?;
            plan
        };
        state.upload_progress = Some(progress::FileProgress {
            total_files: plan.iter().map(|b| b.indices.len() as u64).sum(),
            total_bytes: plan.iter().map(|b| b.size).sum(),
            ..Default::default()
        });
        if plan.is_empty() {
            phase(dir, state, "uploading", "云端已有全部文件，无需上传")?;
            return Ok(());
        }
        let declared = self
            .api(
                &server,
                "POST",
                &format!("/imports/{job}/bundles"),
                Some(json!({ "bundles": plan })),
                true,
            )
            .await?;
        let total_mb = plan.iter().map(|b| b.size).sum::<u64>() as f64 / 1048576.0;
        for (b, bundle) in plan.iter().enumerate() {
            let data = std::fs::read(folder.join(format!("{b}.bin"))).map_err(io)?;
            if data.len() as u64 != bundle.size || project::digest(&data) != bundle.sha256 {
                return Err(fail("SNAPSHOT_CHANGED", "上传包已变化，请取消后重新上传。"));
            }
            let received: HashSet<u64> = declared["bundles"][b]["received"]
                .as_array()
                .map(|r| r.iter().filter_map(Value::as_u64).collect())
                .unwrap_or_default();
            let pending: Vec<(usize, usize)> = (0..data.len())
                .step_by(chunk_bytes)
                .enumerate()
                .filter(|(chunk, _)| !received.contains(&(*chunk as u64)))
                .collect();
            if let Some(progress) = state.upload_progress.as_mut() {
                progress.completed_bytes += bundle.size
                    - pending
                        .iter()
                        .map(|(_, offset)| ((offset + chunk_bytes).min(data.len()) - offset) as u64)
                        .sum::<u64>();
            }
            // Chunk receipts are immutable and idempotent, so a few in flight
            // at once is safe and a lost reply is simply retried next time.
            let client = self.client();
            let mut sends = futures::stream::iter(pending.into_iter().map(|(chunk, offset)| {
                let body = data[offset..(offset + chunk_bytes).min(data.len())].to_vec();
                let path = format!("/imports/{job}/bundles/{b}/chunks/{chunk}");
                let (client, server) = (&client, &server);
                async move {
                    let len = body.len() as u64;
                    client
                        .upload_chunk(server, &path, body, false)
                        .await
                        .map(|_| len)
                }
            }))
            .buffer_unordered(PARALLEL_CHUNKS);
            while let Some(sent) = sends.next().await {
                let sent = sent?;
                let done = state.upload_progress.as_mut().map_or(0, |progress| {
                    progress.completed_bytes += sent;
                    progress.completed_bytes
                });
                state.upload_updated_at = Some(progress::now_ms());
                phase(
                    dir,
                    state,
                    "uploading",
                    &format!(
                        "已上传 {:.1}/{total_mb:.1} MB（第 {}/{} 包）",
                        done as f64 / 1048576.0,
                        b + 1,
                        plan.len()
                    ),
                )?;
            }
            if let Some(progress) = state.upload_progress.as_mut() {
                progress.completed_files += bundle.indices.len() as u64;
            }
        }
        save(&dir.join("state.json"), state)
    }
}
