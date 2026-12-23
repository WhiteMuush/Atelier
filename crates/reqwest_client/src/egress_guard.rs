//! Atelier: refuses requests to Zed Industries servers. Only the extension
//! catalogue stays reachable, and only the user opens it.

use http_client::Uri;

const EXTENSION_CATALOGUE_HOST: &str = "api.zed.dev";
const EXTENSION_CATALOGUE_PATH: &str = "/extensions";

pub fn check(uri: &Uri) -> Result<(), String> {
    let Some(host) = uri.host().map(str::to_ascii_lowercase) else {
        return Ok(());
    };
    let is_zed_industries = host == "zed.dev" || host.ends_with(".zed.dev");
    if !is_zed_industries {
        return Ok(());
    }
    if host == EXTENSION_CATALOGUE_HOST && uri.path().starts_with(EXTENSION_CATALOGUE_PATH) {
        return Ok(());
    }
    Err(format!(
        "Atelier blocked a request to Zed Industries: {uri}"
    ))
}

#[cfg(test)]
mod tests {
    use super::check;

    fn verdict(url: &str) -> bool {
        check(&url.parse().unwrap()).is_ok()
    }

    #[test]
    fn refuses_zed_industries_hosts() {
        assert!(!verdict("https://zed.dev/api/releases/stable/latest"));
        assert!(!verdict("https://api.zed.dev/telemetry/events"));
        assert!(!verdict("https://cloud.zed.dev/client/users/me"));
        assert!(!verdict("https://collab.zed.dev/rpc"));
        assert!(!verdict("https://ZED.DEV/"));
    }

    #[test]
    fn allows_the_extension_catalogue() {
        assert!(verdict("https://api.zed.dev/extensions?filter=docker"));
        assert!(verdict(
            "https://api.zed.dev/extensions/ansible/0.3.0/download"
        ));
    }

    #[test]
    fn allows_everything_else() {
        assert!(verdict(
            "https://github.com/rust-lang/rust-analyzer/releases"
        ));
        assert!(verdict("https://registry.npmjs.org/pyright"));
        assert!(verdict("https://notzed.dev/"));
        assert!(verdict("https://zed.dev.example.com/"));
    }
}
