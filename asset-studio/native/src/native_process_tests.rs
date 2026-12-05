use super::*;
use serde_json::json;

#[test]
fn inline_native_image_is_stripped_before_bounded_metadata_is_queued() {
    let wire = json!({"method":"item/completed","params":{"item":{"type":"imageGeneration","result":"A".repeat(2 * 1024 * 1024),"savedPath":"/native/image.png"}}});
    let decoded = decode_frame(&serde_json::to_vec(&wire).unwrap()).unwrap();
    assert!(decoded["params"]["item"].get("result").is_none());
    assert_eq!(decoded["params"]["item"]["savedPath"], "/native/image.png");
}

#[test]
fn oversized_non_image_metadata_is_rejected() {
    let wire = json!({"method":"unknown","data":"A".repeat(2 * 1024 * 1024)});
    assert!(decode_frame(&serde_json::to_vec(&wire).unwrap()).is_err());
}
