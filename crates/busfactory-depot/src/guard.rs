use std::collections::BTreeMap;

use busfactory_depot_core::worker::{Arch, WorkerInfo};

use crate::bootstrap::{word, API_PORT};
use crate::join::plain;

pub fn digest_pinned(image: &str) -> bool {
    image
        .split_once("@sha256:")
        .is_some_and(|(repository, digest)| !repository.is_empty() && digest.len() == 64 && digest.chars().all(|c| c.is_ascii_hexdigit()))
}

pub fn update_command(guard: &str, reservation: &str, image: &str, quiet: bool, gpu: Option<(&str, u32)>) -> String {
    let (cards, socket) = gpu.map_or_else(
        || (String::new(), String::new()),
        |(gpu_image, expect)| {
            (
                format!(" --gpu-image {gpu_image} --gpu-expect {expect}"),
                "--user 0 --mount-add type=bind,src=/var/run/docker.sock,dst=/var/run/docker.sock ".to_owned(),
            )
        },
    );
    let reservation = if reservation.is_empty() { String::new() } else { format!("{reservation} ") };
    let silence = if quiet { " >/dev/null 2>&1" } else { "" };
    format!(
        "docker service update --detach --secret-rm depot-guard-token {guard} >/dev/null 2>&1; docker service update --detach --config-rm depot-guard-config {guard} >/dev/null 2>&1; docker service update --detach --config-rm depot-ca {guard} >/dev/null 2>&1; docker service update --detach {reservation}{socket}--image {image} --args \"sh -c 'busfactory depot probe --node \\\"\\$NODE_ID\\\"{cards}'\" --env-add NODE_ID={{{{.Node.ID}}}} --env-add DEPOT_CONFIG=/etc/depot/config.toml --secret-add source=depot-guard-token,target=depot-guard-token --config-add source=depot-guard-config,target=/etc/depot/config.toml --config-add source=depot-ca,target=/etc/depot/ca.pem {guard}{silence}"
    )
}

pub fn material_command(scratch: &str, name: &str) -> String {
    let scratch = word(scratch);
    let read = |file: &str| format!("docker run --rm -v {scratch}:/d alpine cat /d/{file}");
    let config = format!(
        "printf '%s\\n' '[client]' 'url = \"https://{name}:{API_PORT}\"' 'token_file = \"/run/secrets/depot-guard-token\"' 'ca_file = \"/etc/depot/ca.pem\"'"
    );
    format!(
        "{{ docker secret inspect depot-guard-token >/dev/null 2>&1 || {{ t=$({}) && [ -n \"$t\" ] && printf %s \"$t\" | docker secret create depot-guard-token -; }}; }} && {{ docker config inspect depot-ca >/dev/null 2>&1 || {} | docker config create depot-ca -; }} && {{ docker config inspect depot-guard-config >/dev/null 2>&1 || {config} | docker config create depot-guard-config -; }}",
        read("state/guard.token"),
        read("tls/ca.crt"),
    )
}

pub fn names_of<'a>(worker: &'a WorkerInfo, workers: &[WorkerInfo]) -> Vec<&'a str> {
    let label = worker
        .host
        .as_deref()
        .filter(|label| workers.iter().filter(|w| w.host.as_deref().is_some_and(|other| other.eq_ignore_ascii_case(label))).count() == 1);
    std::iter::once(worker.hostname.as_str()).chain(label).collect()
}

pub fn target(node: &str, workers: &[WorkerInfo], services: &[String]) -> (String, Option<Arch>) {
    let labelled: Vec<&WorkerInfo> = workers.iter().filter(|w| w.host.as_deref().is_some_and(|label| label.eq_ignore_ascii_case(node))).collect();
    let worker = workers.iter().find(|w| w.hostname.eq_ignore_ascii_case(node)).or(match labelled[..] {
        [one] => Some(one),
        _ => None,
    });
    let names: Vec<&str> = std::iter::once(node).chain(worker.map(|w| names_of(w, workers)).unwrap_or_default()).collect();
    let guard = names
        .iter()
        .find_map(|name| services.iter().find_map(|s| s.strip_prefix("depot-guard-").filter(|listed| listed.eq_ignore_ascii_case(name))))
        .unwrap_or(node);
    (guard.to_owned(), worker.map(|w| w.platform.arch))
}

pub fn image_for(arch: Option<Arch>, images: &BTreeMap<String, String>, single: Option<&str>) -> Option<String> {
    arch.and_then(|a| images.get(a.as_str()).cloned()).or_else(|| single.map(str::to_owned))
}

pub fn choose_image(flag: Option<&str>, images: &BTreeMap<String, String>, single: Option<&str>, arch: Option<Arch>) -> Result<String, String> {
    let image = match flag {
        Some(flag) => flag.to_owned(),
        None => image_for(arch, images, single).ok_or_else(|| match arch {
            Some(arch) => format!("no guard image for {arch}: build and push one with tools/depot-guard-image.sh --push {arch} <registry> on an {arch} machine and list the digest it prints under [guard_images] {arch} in setup.toml, or pass that digest as --image", arch = arch.as_str()),
            None => "the node's architecture is not known, so pass --image".to_owned(),
        })?,
    };
    plain("guard image", &image, "/:@")?;
    Ok(image)
}

pub fn update_node(node: &str, image: &str, gpu: Option<(&str, u32)>) -> Result<String, String> {
    plain("node", node, "")?;
    plain("guard image", image, "/:@")?;
    if let Some((gpu_image, _)) = gpu {
        plain("gpu image", gpu_image, "/:@")?;
    }
    let present = [("secret", "depot-guard-token"), ("config", "depot-guard-config"), ("config", "depot-ca")]
        .iter()
        .map(|(kind, name)| {
            format!("docker {kind} inspect {name} >/dev/null 2>&1 || {{ echo 'the swarm has no {kind} {name}: run depot-setup with a guard image first, or make it as docs/depot/INSTALL.md says' >&2; exit 1; }}; ")
        })
        .collect::<String>();
    let named = format!("depot-guard-{node}");
    let find = format!(
        "guard=$(docker service ls --format '{{{{.Name}}}}' | grep -i -x -F '{named}' | head -n 1); [ -n \"$guard\" ] || {{ echo 'the swarm has no guard service {named} in any letter case: run join for the node once' >&2; exit 1; }}; "
    );
    Ok(format!("{present}{find}{}", update_command("\"$guard\"", "", image, false, gpu)))
}
