use std::collections::BTreeMap;

use busfactory_depot_core::bus::{Arch, BusInfo};

use crate::bootstrap::{word, API_PORT};
use crate::join::plain;

pub fn digest_pinned(image: &str) -> bool {
    image
        .split_once("@sha256:")
        .is_some_and(|(repository, digest)| {
            !repository.is_empty()
                && digest.len() == 64
                && digest.chars().all(|c| c.is_ascii_hexdigit())
        })
}

pub fn update_command(
    guard: &str,
    seat_reservation: &str,
    image: &str,
    quiet: bool,
    gpu: Option<(&str, u32)>,
) -> String {
    let (cards, user, socket) = gpu.map_or_else(
        || (String::new(), "", ":"),
        |(gpu_image, expect)| {
            (
                format!(" --gpu-image {gpu_image} --gpu-expect {expect}"),
                "--user 0 ",
                "printf '%s\\n' \"$have\" | grep -qx -F 'mount /var/run/docker.sock' || mount='--mount-add type=bind,src=/var/run/docker.sock,dst=/var/run/docker.sock'",
            )
        },
    );
    let seat_reservation = if seat_reservation.is_empty() {
        String::new()
    } else {
        format!("{seat_reservation} ")
    };
    let (silence, hide) = if quiet {
        (" >/dev/null 2>&1", " 2>/dev/null")
    } else {
        ("", "")
    };
    r#"(
g=@GUARD@
have=$(docker service inspect --format '{{range .Spec.TaskTemplate.ContainerSpec.Secrets}}secret {{.SecretName}} {{.File.Name}}{{"\n"}}{{end}}{{range .Spec.TaskTemplate.ContainerSpec.Configs}}config {{.ConfigName}} {{.File.Name}}{{"\n"}}{{end}}{{range .Spec.TaskTemplate.ContainerSpec.Mounts}}mount {{.Target}}{{"\n"}}{{end}}' "$g"@HIDE@) || exit 1
flags=
mount=
need() {
  printf '%s\n' "$have" | grep -qx -F "$1 $2 $3" && return 0
  found=$(printf '%s\n' "$have" | grep -F "$1 $2 " | head -n 1)
  [ -z "$found" ] || { echo "$g has $found, not $3: change it by hand, nothing was updated" >&2; exit 1; }
  flags="$flags --$1-add source=$2,target=$3"
}
need secret depot-guard-token depot-guard-token
need config depot-guard-config /etc/depot/config.toml
need config depot-ca /etc/depot/ca.pem
@SOCKET@
docker service update --detach $mount @SEAT@@USER@--image @IMAGE@ --args "sh -c 'busfactory depot probe --bus \"\$BUS_ID\"@CARDS@'" --env-add BUS_ID={{.Node.ID}} --env-add DEPOT_CONFIG=/etc/depot/config.toml $flags "$g"@SILENCE@
)"#
    .replace("@GUARD@", guard)
    .replace("@HIDE@", hide)
    .replace("@SOCKET@", socket)
    .replace("@SEAT@", &seat_reservation)
    .replace("@USER@", user)
    .replace("@IMAGE@", image)
    .replace("@CARDS@", &cards)
    .replace("@SILENCE@", silence)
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

pub fn names_of<'a>(bus: &'a BusInfo, buses: &[BusInfo]) -> Vec<&'a str> {
    let label = bus.host.as_deref().filter(|label| {
        buses
            .iter()
            .filter(|b| {
                b.host
                    .as_deref()
                    .is_some_and(|other| other.eq_ignore_ascii_case(label))
            })
            .count()
            == 1
    });
    std::iter::once(bus.hostname.as_str())
        .chain(label)
        .collect()
}

pub fn target(name: &str, buses: &[BusInfo], services: &[String]) -> (String, Option<Arch>) {
    let labelled: Vec<&BusInfo> = buses
        .iter()
        .filter(|b| {
            b.host
                .as_deref()
                .is_some_and(|label| label.eq_ignore_ascii_case(name))
        })
        .collect();
    let bus = buses
        .iter()
        .find(|b| b.hostname.eq_ignore_ascii_case(name))
        .or(match labelled[..] {
            [one] => Some(one),
            _ => None,
        });
    let names: Vec<&str> = std::iter::once(name)
        .chain(bus.map(|b| names_of(b, buses)).unwrap_or_default())
        .collect();
    let guard = names
        .iter()
        .find_map(|name| {
            services.iter().find_map(|s| {
                s.strip_prefix("depot-guard-")
                    .filter(|listed| listed.eq_ignore_ascii_case(name))
            })
        })
        .unwrap_or(name);
    (guard.to_owned(), bus.map(|b| b.platform.arch))
}

pub fn image_for(
    arch: Option<Arch>,
    images: &BTreeMap<String, String>,
    single: Option<&str>,
) -> Option<String> {
    arch.and_then(|a| images.get(a.as_str()).cloned())
        .or_else(|| single.map(str::to_owned))
}

pub fn choose_image(
    flag: Option<&str>,
    images: &BTreeMap<String, String>,
    single: Option<&str>,
    arch: Option<Arch>,
) -> Result<String, String> {
    let image = match flag {
        Some(flag) => flag.to_owned(),
        None => image_for(arch, images, single).ok_or_else(|| match arch {
            Some(arch) => format!("no guard image for {arch}: build and push one with tools/depot-guard-image.sh --push {arch} <registry> on an {arch} machine and list the digest it prints under [guard_images] {arch} in setup.toml, or pass that digest as --image", arch = arch.as_str()),
            None => "the bus's architecture is not known, so pass --image".to_owned(),
        })?,
    };
    plain("guard image", &image, "/:@")?;
    Ok(image)
}

pub fn update_bus(bus: &str, image: &str, gpu: Option<(&str, u32)>) -> Result<String, String> {
    plain("bus", bus, "")?;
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
    let named = format!("depot-guard-{bus}");
    let find = format!(
        "guard=$(docker service ls --format '{{{{.Name}}}}' | grep -i -x -F '{named}' | head -n 1); [ -n \"$guard\" ] || {{ echo 'the swarm has no guard service {named} in any letter case: run join for the bus once' >&2; exit 1; }}; "
    );
    let before = r#"before=$(docker service inspect --format '{{if .UpdateStatus}}{{.UpdateStatus.StartedAt}}{{end}}' "$guard" 2>/dev/null); "#;
    let wait = r#"(
n=0
pending=0
while [ "$n" -lt 60 ]; do
  reading=$(docker service inspect --format '{{if .UpdateStatus}}{{.UpdateStatus.State}} {{.UpdateStatus.StartedAt}}{{end}}' "$guard")
  state=${reading%% *}
  started=${reading#* }
  case "$state" in
    completed) [ "$started" = "$before" ] || { echo "the new guard of $guard is running"; exit 0; };;
    paused|rollback_started|rollback_completed)
      echo "$guard did not come up: $(docker service inspect --format '{{.UpdateStatus.Message}}' "$guard")" >&2
      docker service ps "$guard" --no-trunc --format '{{.CurrentState}} {{.Error}}' | head -n 3 >&2
      exit 1;;
  esac
  case $(docker service ps "$guard" --filter desired-state=running --format '{{.CurrentState}}' | head -n 1) in
    Pending*) pending=$((pending+1));;
    *) pending=0;;
  esac
  if [ "$pending" -ge 3 ]; then echo "the bus is paused, so $guard starts on the new image when the bus is resumed"; exit 0; fi
  n=$((n+1))
  sleep 2
done
echo "$guard did not come up within two minutes" >&2
docker service ps "$guard" --no-trunc --format '{{.CurrentState}} {{.Error}}' | head -n 3 >&2
exit 1
)"#;
    Ok(format!(
        "{present}{find}{before}{} && {wait}",
        update_command("\"$guard\"", "", image, false, gpu)
    ))
}
