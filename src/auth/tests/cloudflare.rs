use super::*;

fn store_with_token(token: &str) -> AuthStore {
    let mut store = AuthStore::default();
    store.insert(
        CLOUDFLARE_PROVIDER,
        AuthRecord::ApiKey { key: secret(token) },
    );
    store
}

fn resolve(store: &AuthStore, env_token: Option<&str>) -> Result<ResolvedAuth, AuthError> {
    resolve_credentials_for_kind(ProviderKind::Cloudflare, store, |name| {
        (name == CLOUDFLARE_API_TOKEN_ENV)
            .then(|| env_token.map(str::to_string))
            .flatten()
    })
}

#[test]
fn the_environment_token_beats_the_stored_one() {
    let resolved = resolve(&store_with_token("stored"), Some("  from-env  ")).unwrap();

    assert_eq!(
        resolved,
        ResolvedAuth::CloudflareToken {
            token: secret("from-env")
        }
    );
}

#[test]
fn the_stored_token_is_used_when_the_environment_has_none() {
    for env in [None, Some("   ")] {
        let resolved = resolve(&store_with_token("stored"), env).unwrap();

        assert_eq!(
            resolved,
            ResolvedAuth::CloudflareToken {
                token: secret("stored")
            }
        );
    }
}

#[test]
fn a_missing_token_says_how_to_provide_one() {
    let err = resolve(&AuthStore::default(), None).unwrap_err();

    assert!(
        err.to_string().contains(
            "Cloudflare credentials not found; run 'miso auth cloudflare' or set CLOUDFLARE_API_TOKEN"
        ),
        "{err}"
    );
}

#[test]
fn logout_removes_the_cloudflare_record() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    store_with_token("stored").write_to(&path).unwrap();

    remove_auth_records(&path, ProviderKind::Cloudflare).unwrap();

    assert!(
        load_auth_store(&path)
            .unwrap()
            .get(CLOUDFLARE_PROVIDER)
            .is_none()
    );
}

#[test]
fn storing_a_token_round_trips_into_resolution_with_a_private_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");

    store_cloudflare_api_token(&path, "  cf-token  ".to_string()).unwrap();

    let resolved = resolve(&load_auth_store(&path).unwrap(), None).unwrap();
    assert_eq!(
        resolved,
        ResolvedAuth::CloudflareToken {
            token: secret("cf-token")
        }
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[test]
fn storing_a_blank_token_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");

    let err = store_cloudflare_api_token(&path, "   ".to_string()).unwrap_err();

    assert_eq!(err.to_string(), "Cloudflare API token must not be empty");
    assert!(!path.exists());
}
