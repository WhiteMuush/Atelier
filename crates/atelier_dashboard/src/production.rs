//! Tells production targets apart, so changes to them need a stronger confirmation.

const PATTERNS: [&str; 3] = ["prod", "prd", "live"];

/// A Kubernetes context, namespace or registry whose name contains `prod`, `prd` or `live`.
pub fn is_production(name: &str) -> bool {
    let name = name.to_lowercase();
    PATTERNS.iter().any(|pattern| name.contains(pattern))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spots_production_names() {
        assert!(is_production("gke_acme_europe-west1_prod"));
        assert!(is_production("PRD-cluster"));
        assert!(is_production("registry.live.example.com"));
        assert!(!is_production("kind-dev"));
        assert!(!is_production("staging"));
    }
}
