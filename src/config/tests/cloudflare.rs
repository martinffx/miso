use super::*;

fn parse(contents: &str) -> Result<Config, ConfigError> {
    load_with_env(contents, &[])
}

#[test]
fn missing_cloudflare_table_is_none() {
    assert_eq!(parse("").unwrap().cloudflare, None);
}

#[test]
fn https_url_parses() {
    let config =
        parse("[cloudflare]\nurl = \"https://gateway.ai.cloudflare.com/v1/acct/gw\"\n").unwrap();
    let cloudflare = config.cloudflare.unwrap();
    assert_eq!(
        cloudflare.base_url(),
        "https://gateway.ai.cloudflare.com/v1/acct/gw"
    );
}

#[test]
fn trailing_slash_is_trimmed() {
    let config = parse("[cloudflare]\nurl = \"https://example.com/v1/gw/\"\n").unwrap();
    assert_eq!(
        config.cloudflare.unwrap().base_url(),
        "https://example.com/v1/gw"
    );
}

#[test]
fn rejected_urls_name_the_key() {
    for bad in ["http://example.com/v1", "/v1/gw", "not a url", ""] {
        let err = parse(&format!("[cloudflare]\nurl = \"{bad}\"\n")).unwrap_err();
        assert!(
            err.to_string().contains("[cloudflare] url"),
            "{bad:?} gave: {err}"
        );
    }
}

#[test]
fn missing_url_or_unknown_key_is_rejected() {
    assert!(parse("[cloudflare]\n").is_err());
    assert!(parse("[cloudflare]\nurl = \"https://example.com\"\naccount_id = \"x\"\n").is_err());
}

#[test]
fn saving_a_setting_keeps_the_cloudflare_table() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, "[cloudflare]\nurl = \"https://example.com/v1/gw\"\n").unwrap();
    save(&path, &Setting::Theme("dracula".into())).unwrap();
    let config = Config::load_from(&path).unwrap();
    assert_eq!(
        config.cloudflare.unwrap().base_url(),
        "https://example.com/v1/gw"
    );
}

#[test]
fn catalog_lists_the_seventeen_models_in_order() {
    assert_eq!(super::super::cloudflare::MODELS.len(), 17);
    assert_eq!(
        super::super::cloudflare::MODELS[0],
        "moonshotai/kimi-k3.1-pro"
    );
    assert_eq!(super::super::cloudflare::MODELS[16], "minimax/m3.1-flash");
}
