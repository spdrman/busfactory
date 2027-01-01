use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Allowed,
    Denied,
    NotListed,
}

#[derive(Clone, Debug)]
pub struct Policy {
    pub allow_paths: Vec<String>,
    pub allow_env: BTreeSet<String>,
    pub required_paths: Vec<String>,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            allow_paths: Vec::new(),
            allow_env: BTreeSet::new(),
            required_paths: Vec::new(),
            max_file_bytes: 16 << 20,
            max_total_bytes: 512 << 20,
        }
    }
}

fn segment(pattern: &str, text: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == text,
        Some((head, tail)) => text.strip_prefix(head).is_some_and(|rest| {
            (0..=rest.len())
                .filter(|at| rest.is_char_boundary(*at))
                .any(|at| segment(tail, &rest[at..]))
        }),
    }
}

fn glob(pattern: &[&str], path: &[&str]) -> bool {
    match pattern.split_first() {
        None => path.is_empty(),
        Some((&"**", rest)) => (0..=path.len()).any(|skip| glob(rest, &path[skip..])),
        Some((first, rest)) => path
            .split_first()
            .is_some_and(|(part, tail)| segment(first, part) && glob(rest, tail)),
    }
}

fn reaches(pattern: &[&str], dir: &[&str]) -> bool {
    match (pattern.split_first(), dir.split_first()) {
        (_, None) => true,
        (None, Some(_)) => false,
        (Some((&"**", _)), Some(_)) => true,
        (Some((first, rest)), Some((part, tail))) => segment(first, part) && reaches(rest, tail),
    }
}

impl Policy {
    pub fn verdict(&self, relative: &str) -> Verdict {
        let path: Vec<&str> = relative.split('/').collect();
        let lowered = relative.to_ascii_lowercase();
        let folded: Vec<&str> = lowered.split('/').collect();
        const SECRET_LOCATIONS: &[&str] = &[
            "**/.git/**",
            "**/.env",
            "**/.env.*",
            "**/.ssh/**",
            "**/.aws/**",
            "**/.gnupg/**",
            "**/.kube/**",
            "**/.docker/config.json",
            "**/.netrc",
            "**/.npmrc",
            "**/.pypirc",
            "**/.git-credentials",
            "**/.config/gh/**",
            "**/.cargo/credentials",
            "**/.cargo/credentials.toml",
            "**/*.pem",
            "**/*.key",
            "**/*.p12",
            "**/id_rsa*",
            "**/id_ed25519*",
            "**/*.p8",
            "**/*.jks",
            "**/*.keystore",
            "**/*.kdbx",
            "**/*.tfstate",
            "**/*.tfvars",
            "**/credentials.json",
            "**/service-account*.json",
            "**/.vault-token",
            "**/.boto",
            "**/.terraformrc",
            "**/.htpasswd",
            "**/.envrc",
            "**/*.pfx",
            "**/id_ecdsa*",
            "**/id_dsa*",
            "**/.pgpass",
        ];
        let matches =
            |pattern: &str, path: &[&str]| glob(&pattern.split('/').collect::<Vec<_>>(), path);
        if SECRET_LOCATIONS
            .iter()
            .any(|pattern| matches(pattern, &folded))
        {
            Verdict::Denied
        } else if self
            .allow_paths
            .iter()
            .any(|pattern| matches(pattern.as_str(), &path))
        {
            Verdict::Allowed
        } else {
            Verdict::NotListed
        }
    }

    pub fn reaches_into(&self, directory: &str) -> bool {
        let dir: Vec<&str> = directory.split('/').collect();
        self.allow_paths
            .iter()
            .any(|pattern| reaches(&pattern.split('/').collect::<Vec<_>>(), &dir))
    }
}
