//! Provider-add replay compatibility across the empty Model list shapes.

use neha::surface::{CommandCall, ProviderAdd, ProviderProtocol};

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
        personal: false,
    }
}

#[test]
fn an_empty_model_add_accepts_the_shape_that_omitted_models() {
    let arguments = empty_add();
    let primary = fingerprint(&CommandCall::ProviderAdd(arguments.clone())).unwrap();
    let alternate = alternate_provider_add_fingerprint(&arguments)
        .unwrap()
        .unwrap();

    assert_eq!(alternate, "v1:UCvaeI4mz3wxObbLOoGnPqwLPKU_D6QWda55PTWSPK4");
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

    let mut subset = empty_add();
    subset.selected_models.push("atlas".to_owned());
    assert!(
        alternate_provider_add_fingerprint(&subset)
            .unwrap()
            .is_none()
    );
}
