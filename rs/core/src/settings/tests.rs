use super::*;
use serde_json::json;
use std::path::PathBuf;

struct Profile(PathBuf);
impl Profile {
    fn new() -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.context")
            .join(format!("settings-test-{}", Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Profile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn reload_preserves_overrides_and_invalid_saves_leave_prior_settings() {
    let profile = Profile::new();
    let dir = &profile.0;
    let mut settings = load(dir).unwrap();
    assert_eq!(
        settings.models[0].model,
        "deepseek/deepseek-v4.1-flash-1214"
    );
    assert!(settings.models[0].max_tokens.is_none());
    settings.models[0].max_tokens = Some(180_000);
    settings.models[0].provider =
        Some(json!({"order":["Test"],"only":["Test"],"allow_fallbacks":false}));
    settings.default_model = settings.models[1].id.clone();
    for proxy in [
        Some("socks5h://localhost:3322".into()),
        Some(String::new()),
        None,
    ] {
        settings.proxy = proxy;
        save(dir, &settings).unwrap();
        let loaded = load(dir).unwrap();
        assert_eq!(loaded.proxy, settings.proxy);
        assert_eq!(loaded.default_model, settings.default_model);
        assert_eq!(loaded.models, settings.models);
    }
    settings.models[0].endpoint = "https://service.invalid?key=example".into();
    assert!(save(dir, &settings).is_err());
    assert_eq!(load(dir).unwrap().models[0].max_tokens, Some(180_000));
}

#[test]
fn cached_settings_follow_same_length_edits_and_never_hide_a_broken_file() {
    let profile = Profile::new();
    let dir = &profile.0;
    let file = dir.join("settings.json");
    let cache = SettingsCache::default();
    let mut settings = Settings::default();
    settings.proxy = Some("http://127.0.0.1:12121".into());
    save(dir, &settings).unwrap();
    let original = cache.load(dir).unwrap();
    assert_eq!(original.proxy, settings.proxy);

    settings.proxy = Some("http://127.0.0.1:12122".into());
    save(dir, &settings).unwrap();
    assert_eq!(cache.load(dir).unwrap().proxy, settings.proxy);
    assert_eq!(original.proxy.as_deref(), Some("http://127.0.0.1:12121"));

    settings.models[0].endpoint = "invalid".into();
    fs::write(&file, serde_json::to_vec(&settings).unwrap()).unwrap();
    assert_eq!(cache.load(dir).unwrap_err(), load(dir).unwrap_err());
    fs::remove_file(file).unwrap();
    assert_eq!(cache.load(dir).unwrap().proxy, Settings::default().proxy);
}

#[test]
fn credentials_in_urls_or_routing_fields_are_rejected_without_echo() {
    for address in [
        "https://user:example@chat.invalid/v1",
        "https://chat.invalid/v1?key=example",
        "https://chat.invalid/v1#example",
    ] {
        let mut s = Settings::default();
        s.models[0].endpoint = address.into();
        assert!(!s.validate().unwrap_err().contains("example"));
        s.models[0].endpoint = "https://chat.invalid".into();
        s.proxy = Some(address.into());
        assert!(!s.validate().unwrap_err().contains("example"));
    }
    for route in [
        json!({"apiKey":"example"}),
        json!({"only":[{"key":"example"}]}),
        json!({"max_price":{"secret":"example"}}),
    ] {
        assert!(!validate_provider(&route).unwrap_err().contains("example"));
    }
}

#[test]
fn endpoint_identity_includes_profile_protocol_port_and_path() {
    let mut model = Settings::default().models.remove(0);
    let dir = Path::new("profile");
    let original = account(dir, &model).unwrap();
    assert_ne!(account(Path::new("other"), &model).unwrap(), original);
    model.endpoint = "https://OPENROUTER.AI:443/api/v1/".into();
    assert_eq!(account(dir, &model).unwrap(), original);
    model.protocol = Protocol::Chat;
    assert_ne!(account(dir, &model).unwrap(), original);
    model.protocol = Protocol::OpenRouter;
    for base in [
        "https://openrouter.ai/api/V1",
        "https://openrouter.ai:8443/api/v1",
        "https://custom.invalid/api/v1",
        "http://openrouter.ai/api/v1",
    ] {
        model.endpoint = base.into();
        assert_ne!(account(dir, &model).unwrap(), original);
    }
}

#[test]
fn reject_invisible_route_aliases_and_unsaved_changes_before_keychain_access() {
    let profile = Profile::new();
    let dir = &profile.0;
    let settings = Settings::default();
    save(dir, &settings).unwrap();
    let mut draft = settings.models[0].clone();
    let router = saved_account(dir, &draft).unwrap();
    let other = settings
        .models
        .iter()
        .find(|m| m.id != draft.id && m.protocol == Protocol::OpenRouter)
        .unwrap();
    assert_eq!(saved_account(dir, other).unwrap(), router);
    draft.protocol = Protocol::Chat;
    assert!(saved_account(dir, &draft).is_err());
    draft.protocol = Protocol::OpenRouter;
    draft.endpoint = "https://custom.invalid/v1".into();
    assert!(saved_account(dir, &draft).is_err());
    for altered in [
        "\u{0007}https://openrouter.ai/api/v1",
        "https://openrouter.ai/api/v1\u{001f}",
        "https://openrouter.ai/api/v1/\u{007f}private",
    ] {
        draft.endpoint = altered.into();
        assert!(account(dir, &draft).is_err());
    }
    assert_eq!(load(dir).unwrap().models, settings.models);
}

#[test]
fn failed_save_after_an_unreadable_file_preserves_the_original_for_recovery() {
    let profile = Profile::new();
    let dir = &profile.0;
    let settings = load(dir).unwrap();
    let path = dir.join("settings.json");
    let partial = br#"{"models":[{"model":"example"}"#;
    fs::write(&path, partial).unwrap();
    assert!(load(dir).is_err());
    assert!(save(dir, &settings).is_err());
    assert_eq!(fs::read(&path).unwrap(), partial);
}

#[test]
fn reset_only_archives_invalid_settings_and_preserves_existing_files() {
    let profile = Profile::new();
    let dir = &profile.0;
    let path = dir.join("settings.json");
    let archived = dir.join("settings.invalid.json");
    assert!(reset_invalid(dir).is_err());
    let mut settings = Settings {
        proxy: Some(String::new()),
        ..Default::default()
    };
    save(dir, &settings).unwrap();
    assert!(reset_invalid(dir).is_err());
    assert_eq!(load(dir).unwrap().proxy.as_deref(), Some(""));
    assert!(!archived.exists());

    let partial = br#"{"models":["#;
    fs::write(&path, partial).unwrap();
    assert!(load(dir).unwrap_err().starts_with("RS 设置文件无效"));
    reset_invalid(dir).unwrap();
    assert_eq!(fs::read(&archived).unwrap(), partial);
    assert_eq!(load(dir).unwrap().default_model, "router-flash");
    settings.default_model = "missing".into();
    let invalid = serde_json::to_vec(&settings).unwrap();
    fs::write(&path, &invalid).unwrap();
    assert!(load(dir).unwrap_err().starts_with("RS 设置文件无效"));
    reset_invalid(dir).unwrap();
    assert_eq!(fs::read(&archived).unwrap(), partial);
    assert_eq!(
        fs::read(dir.join("settings.invalid-2.json")).unwrap(),
        invalid
    );
    fs::write(&path, b"broken").unwrap();
    assert!(reset_invalid(dir).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"broken");
    assert_eq!(fs::read_dir(dir).unwrap().count(), 3);
}

#[test]
fn provider_credentials_are_scoped_masked_rotated_and_replaced_by_id() {
    let scope = Uuid::new_v4();
    let dir = Path::new("isolated");
    let mut model = Settings::default().models.remove(0);
    let previous = account(dir, &model).unwrap();
    model.id = format!("rs-provider/{scope}/custom::first");
    let identity = account(dir, &model).unwrap();
    assert_ne!(identity, previous);
    model.id = format!("rs-provider/{scope}/custom::second");
    assert_eq!(account(dir, &model).unwrap(), identity);
    model.id = format!("rs-provider/{scope}/other::first");
    assert_ne!(account(dir, &model).unwrap(), identity);
    model.id = format!("rs-provider/{}/custom::first", Uuid::new_v4());
    assert_ne!(account(dir, &model).unwrap(), identity);
    model.id = format!("rs-provider/{scope}/custom::first");
    model.endpoint.push_str("/different");
    assert_ne!(account(dir, &model).unwrap(), identity);

    let mut keys: Vec<ProviderKey> = serde_json::from_value(json!([
        {"id":"a","key":"example-one","label":"研究用","isEnabled":true},
        {"id":"b","key":"example-disabled","isEnabled":false},
        {"id":"c","key":"example-two","isEnabled":true}
    ]))
    .unwrap();
    let bundle = encode_keys(&mut keys, &[]).unwrap();
    assert!(bundle.bytes().all(|byte| byte.is_ascii_graphic()));
    let stored = decode_keys(&bundle).unwrap();
    assert_eq!(next_key(&identity, &stored).unwrap(), "example-one");
    assert_eq!(next_key(&identity, &stored).unwrap(), "example-two");
    assert_eq!(next_key(&identity, &stored).unwrap(), "example-one");
    let views = keys.into_iter().map(ProviderKey::view).collect::<Vec<_>>();
    let display = serde_json::to_string(&views).unwrap();
    assert!(!display.contains("example-"));
    assert!(display.contains("keychainOnly"));
    assert!(resolve_key(&[], &views[0].key, None).is_err());
    assert!(resolve_key(&stored, &views[0].key, Some("c")).is_err());
    let mut next: Vec<ProviderKey> = serde_json::from_value(json!([
        {"id":"a","key":views[0].key,"isEnabled":false},
        {"id":"c","key":"replacement","isEnabled":true}
    ]))
    .unwrap();
    let patched = decode_keys(&encode_keys(&mut next, &stored).unwrap()).unwrap();
    assert_eq!(next_key(&identity, &patched).unwrap(), "replacement");
    assert_eq!(patched[0].key, "example-one");
    assert_eq!(
        decode_keys("legacy-secret").unwrap()[0].key,
        "legacy-secret"
    );
}

#[test]
fn model_check_rejects_stale_and_disabled_references_but_accepts_explicit_input() {
    let saved: Vec<ProviderKey> = serde_json::from_value(json!([
        {"id":"a","key":"sample-active","isEnabled":true},
        {"id":"b","key":"sample-disabled","isEnabled":false}
    ]))
    .unwrap();
    assert_eq!(
        resolve_key(&saved, "RS-KEYCHAIN-a", None).unwrap(),
        "sample-active"
    );
    assert!(resolve_key(&[], "RS-KEYCHAIN-a", None).is_err());
    assert!(resolve_key(&saved, "RS-KEYCHAIN-b", None).is_err());
    assert_eq!(
        resolve_key(&saved, "RS-KEYCHAIN-b", Some("b")).unwrap(),
        "sample-disabled"
    );
    assert_eq!(resolve_key(&[], "temporary", None).unwrap(), "temporary");
}

#[test]
#[ignore = "explicit macOS Keychain integration test with an isolated temporary profile"]
fn keychain_round_trip() {
    let profile = Profile::new();
    let dir = &profile.0;
    let mut settings = Settings::default();
    settings.models[0].endpoint = format!("https://{}.invalid/v1", Uuid::new_v4());
    save(dir, &settings).unwrap();
    let model = &settings.models[0];
    assert!(!has_api_key(dir, model).unwrap());
    let sample = Uuid::new_v4().to_string();
    set_api_key(dir, model, &sample).unwrap();
    let exists = has_api_key(dir, model);
    let read = api_key(dir, model);
    let mut other = model.clone();
    other.endpoint.push_str("/separate");
    let isolated = api_key(dir, &other);
    let changed = set_api_key(dir, model, "test-second");
    let current = api_key(dir, model);
    set_api_key(dir, model, "").unwrap();
    assert!(!has_api_key(dir, model).unwrap());
    assert!(exists.unwrap() && read.unwrap() == sample);
    assert!(isolated.is_err());
    assert!(changed.is_ok() && current.unwrap() == "test-second");
    let file = fs::read_to_string(dir.join("settings.json")).unwrap();
    assert!(!file.contains(&sample) && !file.contains("test-second"));
}
