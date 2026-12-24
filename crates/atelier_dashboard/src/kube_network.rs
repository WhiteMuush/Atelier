//! What surrounds the workloads of a cluster: the ingresses and services that lead to them,
//! and the volumes they keep their data on.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::probes::Workload;

/// The kinds to ask `kubectl get` for, in one request.
pub const KINDS: &str =
    "services,ingresses.networking.k8s.io,persistentvolumeclaims,endpointslices.discovery.k8s.io";

#[derive(Clone, Debug, Default)]
pub struct Network {
    pub services: Vec<Service>,
    pub ingresses: Vec<Ingress>,
    pub claims: Vec<Claim>,
}

#[derive(Clone, Debug, Default)]
pub struct Service {
    pub namespace: String,
    pub name: String,
    pub kind: String,
    pub ports: Vec<u64>,
    pub selector: BTreeMap<String, String>,
    /// Whether a ready pod answers. Unknown when the cluster gives no endpoints for it.
    pub answers: Option<bool>,
}

#[derive(Clone, Debug, Default)]
pub struct Ingress {
    pub namespace: String,
    pub name: String,
    pub hosts: Vec<String>,
    pub services: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Claim {
    pub namespace: String,
    pub name: String,
    pub phase: String,
    pub size: String,
    pub class: String,
}

pub fn text(value: &Value, pointer: &str) -> String {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

pub fn list<'a>(value: &'a Value, pointer: &str) -> &'a [Value] {
    value
        .pointer(pointer)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// The string map at `pointer`, such as labels or a selector.
pub fn string_map(value: Option<&Value>) -> BTreeMap<String, String> {
    value
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_string())))
        .collect()
}

pub fn parse(json: &str) -> anyhow::Result<Network> {
    let root: Value = serde_json::from_str(json)?;
    let mut network = Network::default();
    let mut ready: BTreeMap<(String, String), bool> = BTreeMap::new();
    for item in list(&root, "/items") {
        let namespace = text(item, "/metadata/namespace");
        let name = text(item, "/metadata/name");
        match text(item, "/kind").as_str() {
            "Service" => network.services.push(Service {
                kind: text(item, "/spec/type"),
                ports: list(item, "/spec/ports")
                    .iter()
                    .filter_map(|port| port.get("port")?.as_u64())
                    .collect(),
                selector: string_map(item.pointer("/spec/selector")),
                answers: None,
                namespace,
                name,
            }),
            "Ingress" => {
                let mut hosts = BTreeSet::new();
                let mut services = BTreeSet::new();
                services.insert(text(item, "/spec/defaultBackend/service/name"));
                for rule in list(item, "/spec/rules") {
                    hosts.insert(text(rule, "/host"));
                    for path in list(rule, "/http/paths") {
                        services.insert(text(path, "/backend/service/name"));
                    }
                }
                let named = |names: BTreeSet<String>| {
                    names.into_iter().filter(|name| !name.is_empty()).collect()
                };
                network.ingresses.push(Ingress {
                    namespace,
                    name,
                    hosts: named(hosts),
                    services: named(services),
                });
            }
            "PersistentVolumeClaim" => {
                let capacity = text(item, "/status/capacity/storage");
                network.claims.push(Claim {
                    namespace,
                    name,
                    phase: text(item, "/status/phase"),
                    size: if capacity.is_empty() {
                        text(item, "/spec/resources/requests/storage")
                    } else {
                        capacity
                    },
                    class: text(item, "/spec/storageClassName"),
                });
            }
            "EndpointSlice" => {
                let service = text(item, "/metadata/labels/kubernetes.io~1service-name");
                // An endpoint whose readiness is not said is ready, as Kubernetes defines it.
                let answers = list(item, "/endpoints").iter().any(|endpoint| {
                    endpoint
                        .pointer("/conditions/ready")
                        .and_then(Value::as_bool)
                        .unwrap_or(true)
                });
                *ready.entry((namespace, service)).or_default() |= answers;
            }
            _ => {}
        }
    }
    for service in &mut network.services {
        let key = (service.namespace.clone(), service.name.clone());
        service.answers = ready.get(&key).copied();
    }
    Ok(network)
}

impl Service {
    pub fn leads_to(&self, workload: &Workload) -> bool {
        !self.selector.is_empty()
            && workload.namespace.as_ref() as &str == self.namespace
            && self
                .selector
                .iter()
                .all(|(key, value)| workload.labels.get(key) == Some(value))
    }
}

impl Claim {
    /// A stateful set names its claims `<template>-<name>-<number>`, kept here as `<template>-<name>-*`.
    pub fn is_mounted_by(&self, workload: &Workload) -> bool {
        workload.namespace.as_ref() as &str == self.namespace
            && workload
                .claims
                .iter()
                .any(|claim| match claim.strip_suffix('*') {
                    Some(prefix) => self.name.strip_prefix(prefix).is_some_and(|number| {
                        !number.is_empty() && number.chars().all(|c| c.is_ascii_digit())
                    }),
                    None => *claim == self.name,
                })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const NETWORK: &str = r#"{"items":[
{"kind":"Service","metadata":{"name":"api","namespace":"default"},"spec":{"type":"ClusterIP","ports":[{"port":80}],"selector":{"app":"api"}}},
{"kind":"Service","metadata":{"name":"idle","namespace":"default"},"spec":{"selector":{"app":"gone"}}},
{"kind":"Service","metadata":{"name":"other","namespace":"else"},"spec":{"selector":{"app":"api"}}},
{"kind":"EndpointSlice","metadata":{"name":"api-1","namespace":"default","labels":{"kubernetes.io/service-name":"api"}},"endpoints":[{"conditions":{"ready":true}}]},
{"kind":"EndpointSlice","metadata":{"name":"idle-1","namespace":"default","labels":{"kubernetes.io/service-name":"idle"}},"endpoints":null},
{"kind":"Ingress","metadata":{"name":"web","namespace":"default"},"spec":{"rules":[{"host":"shop.example.com","http":{"paths":[{"backend":{"service":{"name":"api"}}},{"backend":{"service":{"name":"missing"}}}]}}]}},
{"kind":"PersistentVolumeClaim","metadata":{"name":"data-api-0","namespace":"default"},"spec":{"storageClassName":"fast"},"status":{"phase":"Bound","capacity":{"storage":"10Gi"}}},
{"kind":"PersistentVolumeClaim","metadata":{"name":"data-api-old","namespace":"default"},"status":{"phase":"Pending"}}
]}"#;

    #[test]
    fn reads_what_surrounds_the_workloads() {
        let network = parse(NETWORK).unwrap();
        let answers: Vec<_> = network.services.iter().map(|s| s.answers).collect();
        assert_eq!(answers, [Some(true), Some(false), None]);
        assert_eq!(network.services[0].ports, [80]);
        assert_eq!(network.ingresses[0].hosts, ["shop.example.com"]);
        assert_eq!(network.ingresses[0].services, ["api", "missing"]);
        assert_eq!(network.claims[0].size, "10Gi");
        assert_eq!(network.claims[1].phase, "Pending");
    }
}
