use super::push_tests::{confirm_upload, fixture};
use super::*;
use bundle::group;
use std::collections::HashSet;
use std::io::Read;

fn sized(sizes: &[u64]) -> Vec<Value> {
    sizes.iter().map(|size| json!({ "size": size })).collect()
}

#[test]
fn groups_follow_manifest_order_skip_reused_and_isolate_large_files() {
    let files = sized(&[10, 20, 30, 100, 5, 5]);
    assert_eq!(
        group(&files, &HashSet::from([1]), 50, 10),
        vec![vec![0, 2], vec![3], vec![4, 5]]
    );
    assert_eq!(
        group(&files, &(0..6).collect(), 50, 10),
        Vec::<Vec<usize>>::new()
    );
    assert_eq!(
        group(&sized(&[0, 0]), &HashSet::new(), 50, 10),
        vec![vec![0, 1]]
    );
    // An empty file never joins an oversized file: the server refuses a
    // multi-file bundle over the limit. It may still join a bundle within it.
    assert_eq!(
        group(&sized(&[100, 0, 100]), &HashSet::new(), 50, 10),
        vec![vec![0], vec![1], vec![2]]
    );
    assert_eq!(
        group(&sized(&[50, 0, 1]), &HashSet::new(), 50, 10),
        vec![vec![0, 1], vec![2]]
    );
    assert_eq!(
        group(&sized(&[1, 1, 1]), &HashSet::new(), 50, 2),
        vec![vec![0, 1], vec![2]]
    );
}

/// Every PUT body for one bundle, in chunk order, decoded per its encoding.
fn bundle_bytes(uploads: &[HttpRequest], b: usize, spec: &Value) -> (Vec<u8>, Vec<usize>) {
    let mut chunks: Vec<(usize, Vec<u8>)> = uploads
        .iter()
        .filter_map(|r| {
            let rest = r.url.split(&format!("/bundles/{b}/chunks/")).nth(1)?;
            Some((rest.parse().unwrap(), r.body.clone().unwrap()))
        })
        .collect();
    chunks.sort_by_key(|(n, _)| *n);
    let numbers = chunks.iter().map(|(n, _)| *n).collect();
    let encoded: Vec<u8> = chunks.into_iter().flat_map(|(_, body)| body).collect();
    if spec["encoding"] == "identity" {
        return (encoded, numbers);
    }
    let mut decoded = vec![];
    flate2::read::GzDecoder::new(encoded.as_slice())
        .read_to_end(&mut decoded)
        .unwrap();
    (decoded, numbers)
}

#[tokio::test]
async fn bundled_upload_sends_only_missing_files_in_resumable_chunks() {
    use sha2::{Digest, Sha256};
    for resumed in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let (router, cloud, root, dir, mut state) = fixture(temp.path());
        // Incompressible and larger than one chunk: an identity bundle of two chunks.
        let packed: Vec<u8> = (0..140_000_u32)
            .flat_map(|i| Sha256::digest(i.to_le_bytes()))
            .collect();
        std::fs::write(root.join("packed.bin"), &packed).unwrap();
        std::fs::write(root.join("game.js"), b"const value = 123;\n".repeat(10000)).unwrap();
        std::fs::write(root.join("kept.txt"), b"already in the cloud").unwrap();
        *cloud.bundle.lock().unwrap() = Some(vec!["kept.txt"]);
        if resumed {
            *cloud.received.lock().unwrap() = json!([0]);
        }
        confirm_upload(&router, &root, &dir, &mut state).await;
        router
            .workflow(&root, &dir, &mut state, true)
            .await
            .unwrap();
        assert_eq!(state.phase, "ready");
        let calls = cloud.calls.lock().unwrap();
        assert!(!calls.iter().any(|c| c.ends_with("/url")), "{calls:?}");
        let manifest = cloud.manifest.lock().unwrap();
        let files = manifest["files"].as_array().unwrap();
        let declared = cloud.declared.lock().unwrap();
        let bundles = declared["bundles"].as_array().unwrap();
        let uploads = cloud.uploads.lock().unwrap();
        let mut covered = vec![];
        for (b, spec) in bundles.iter().enumerate() {
            let indices: Vec<usize> = spec["indices"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i.as_u64().unwrap() as usize)
                .collect();
            let chunks = spec["size"].as_u64().unwrap().div_ceil(4 * 1024 * 1024) as usize;
            if b == 0 && resumed {
                let sent: Vec<String> = uploads
                    .iter()
                    .filter(|r| r.url.contains("/bundles/0/chunks/"))
                    .map(|r| r.url.rsplit('/').next().unwrap().to_string())
                    .collect();
                // An acknowledged chunk is never resent; the rest still are.
                assert!(chunks > 1);
                assert_eq!(sent.len(), chunks - 1);
                assert!(!sent.contains(&"0".to_string()));
                covered.extend(indices);
                continue;
            }
            let (bytes, numbers) = bundle_bytes(&uploads, b, spec);
            assert_eq!(numbers, (0..chunks).collect::<Vec<_>>());
            // The server splits by manifest sizes; each slice must be the frozen file.
            let mut offset = 0;
            for &index in &indices {
                let size = files[index]["size"].as_u64().unwrap() as usize;
                assert_eq!(
                    project::digest(&bytes[offset..offset + size]),
                    files[index]["sha256"],
                    "{}",
                    files[index]["path"]
                );
                offset += size;
            }
            assert_eq!(offset, bytes.len());
            covered.extend(indices);
        }
        // A static game's output is its source, so kept.txt is reused twice.
        let expected: Vec<usize> = (0..files.len())
            .filter(|i| files[*i]["path"] != "kept.txt")
            .collect();
        assert!(expected.len() + 2 == files.len());
        covered.sort();
        assert_eq!(covered, expected);
        assert!(bundles.iter().any(|b| b["encoding"] == "gzip"));
        assert!(!uploads.iter().any(|r| r.url.contains("/files/")));
    }
}

#[tokio::test]
async fn interrupted_bundled_upload_reuses_its_plan_and_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud, root, dir, mut state) = fixture(temp.path());
    *cloud.bundle.lock().unwrap() = Some(vec![]);
    confirm_upload(&router, &root, &dir, &mut state).await;
    // Drop the connection on the first chunk; the retry must re-declare the
    // identical bundles (the mock asserts it) and send the same bytes.
    cloud
        .fail_bundle_chunk
        .store(true, std::sync::atomic::Ordering::SeqCst);
    router
        .workflow(&root, &dir, &mut state, true)
        .await
        .expect_err("the first chunk fails");
    let op = operation_dir(&dir, &state).unwrap();
    let plan_path = op.join("bundles/job_source/plan.json");
    let plan: Vec<bundle::Bundle> = load(&plan_path).unwrap();
    assert!(!plan.is_empty());
    std::fs::write(root.join("index.html"), b"local edit after packing").unwrap();
    router
        .workflow(&root, &dir, &mut state, true)
        .await
        .unwrap();
    assert_eq!(state.phase, "ready");
    let again: Vec<bundle::Bundle> = load(&plan_path).unwrap();
    assert_eq!(plan, again);
}
