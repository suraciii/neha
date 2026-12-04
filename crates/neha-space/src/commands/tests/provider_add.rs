//! Provider-add replay compatibility across the empty Model list shapes.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use neha::surface::{CommandCall, ProviderAdd, ProviderProtocol};
use sha2::{Digest, Sha256};

use super::super::{alternate_provider_add_fingerprint, fingerprint};

fn empty_add() -> ProviderAdd {
    ProviderAdd {
        declarations: Vec::new(),
        metadata_vendor: None,
        protocol: ProviderProtocol::ChatCompletions,
        base_url: "http://127.0.0.1:8000/v1".to_owned(),
        api_key: "sk-test".to_owned(),
        models: Vec::new(),
        default_model: None,
        thinking: None,
        vendor: None,
        discover: true,
        selected_models: Vec::new(),
    }
}

#[test]
fn an_empty_model_add_accepts_the_shape_that_omitted_models() {
    let arguments = empty_add();
    let primary = fingerprint(&CommandCall::ProviderAdd(arguments.clone())).unwrap();
    let alternate = alternate_provider_add_fingerprint(&arguments)
        .unwrap()
        .unwrap();

    let mut value = serde_json::to_value(CommandCall::ProviderAdd(arguments.clone())).unwrap();
    value.as_object_mut().unwrap().remove("models");
    let expected = format!(
        "v1:{}",
        URL_SAFE_NO_PAD.encode(Sha256::digest(serde_json::to_vec(&value).unwrap()))
    );
    assert_eq!(alternate, expected);
    assert_ne!(primary, alternate);

    let mut named = arguments;
    named.models.push(neha::surface::ModelSpec {
        name: "atlas".to_owned(),
        context_limit: 128_000,
        max_output: 8_192,
        reads_images: false,
        thinks: false,
        tools: true,
        thinking: None,
        thinking_levels: Vec::new(),
    });
    named.discover = false;
    assert!(
        alternate_provider_add_fingerprint(&named)
            .unwrap()
            .is_none()
    );
}
