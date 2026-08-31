use std::{
    collections::{BTreeSet, HashSet},
    env, fs,
    path::{Path, PathBuf},
};

const MAX_INCLUDE_DEPTH: usize = 16;
const MAX_CONFIG_FILES: usize = 256;

pub fn configured_hosts() -> Vec<String> {
    let Some(home) = env::var_os("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    hosts_from_config(&home.join(".ssh/config"), &home.join(".ssh"))
}

fn hosts_from_config(config: &Path, user_ssh_dir: &Path) -> Vec<String> {
    let mut hosts = BTreeSet::new();
    let mut visited = HashSet::new();
    parse_file(config, user_ssh_dir, 0, &mut visited, &mut hosts);
    hosts.into_iter().collect()
}

fn parse_file(
    path: &Path,
    user_ssh_dir: &Path,
    depth: usize,
    visited: &mut HashSet<PathBuf>,
    hosts: &mut BTreeSet<String>,
) {
    if depth > MAX_INCLUDE_DEPTH || visited.len() >= MAX_CONFIG_FILES {
        return;
    }
    let identity = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if !visited.insert(identity) {
        return;
    }
    let Ok(source) = fs::read_to_string(path) else {
        return;
    };
    for line in source.lines() {
        let tokens = tokenize(line);
        let Some(directive) = tokens.first() else {
            continue;
        };
        if directive.eq_ignore_ascii_case("host") {
            for alias in &tokens[1..] {
                if is_concrete_alias(alias) {
                    hosts.insert(alias.clone());
                }
            }
        } else if directive.eq_ignore_ascii_case("include") {
            for pattern in &tokens[1..] {
                for included in expand_include(pattern, user_ssh_dir) {
                    parse_file(&included, user_ssh_dir, depth + 1, visited, hosts);
                }
            }
        }
    }
}

fn is_concrete_alias(alias: &str) -> bool {
    !alias.is_empty()
        && !alias.starts_with('!')
        && !alias
            .bytes()
            .any(|byte| matches!(byte, b'*' | b'?' | b'[' | b']'))
}

fn tokenize(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut token = String::new();
    let mut quote = None;
    let mut escaped = false;
    for character in line.chars() {
        if escaped {
            token.push(character);
            escaped = false;
            continue;
        }
        if character == '\\' {
            escaped = true;
            continue;
        }
        if let Some(expected) = quote {
            if character == expected {
                quote = None;
            } else {
                token.push(character);
            }
            continue;
        }
        match character {
            '\'' | '"' => quote = Some(character),
            '#' => break,
            character if character.is_whitespace() => {
                if !token.is_empty() {
                    tokens.push(std::mem::take(&mut token));
                }
            }
            _ => token.push(character),
        }
    }
    if escaped {
        token.push('\\');
    }
    if !token.is_empty() {
        tokens.push(token);
    }
    tokens
}

fn expand_include(pattern: &str, user_ssh_dir: &Path) -> Vec<PathBuf> {
    let home = user_ssh_dir.parent().unwrap_or(user_ssh_dir);
    let pattern = pattern.replace("%d", &home.to_string_lossy());
    let path = if pattern == "~" {
        home.to_path_buf()
    } else if let Some(relative) = pattern.strip_prefix("~/") {
        home.join(relative)
    } else {
        let path = Path::new(&pattern);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            user_ssh_dir.join(path)
        }
    };
    let components = path
        .to_string_lossy()
        .split('/')
        .filter(|component| !component.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let mut matches = Vec::new();
    expand_components(PathBuf::from("/"), &components, &mut matches);
    matches.sort();
    matches
}

fn expand_components(base: PathBuf, components: &[String], matches: &mut Vec<PathBuf>) {
    let Some((component, rest)) = components.split_first() else {
        if base.is_file() {
            matches.push(base);
        }
        return;
    };
    if has_wildcard(component) {
        let Ok(entries) = fs::read_dir(&base) else {
            return;
        };
        for entry in entries.flatten() {
            if wildcard_matches(component.as_bytes(), entry.file_name().as_encoded_bytes()) {
                expand_components(entry.path(), rest, matches);
            }
        }
    } else {
        expand_components(base.join(component), rest, matches);
    }
}

fn has_wildcard(component: &str) -> bool {
    component
        .bytes()
        .any(|byte| matches!(byte, b'*' | b'?' | b'['))
}

fn wildcard_matches(pattern: &[u8], value: &[u8]) -> bool {
    if pattern.is_empty() {
        return value.is_empty();
    }
    match pattern[0] {
        b'*' => {
            wildcard_matches(&pattern[1..], value)
                || (!value.is_empty() && wildcard_matches(pattern, &value[1..]))
        }
        b'?' => !value.is_empty() && wildcard_matches(&pattern[1..], &value[1..]),
        b'[' => match_character_class(pattern, value),
        byte => {
            !value.is_empty() && byte == value[0] && wildcard_matches(&pattern[1..], &value[1..])
        }
    }
}

fn match_character_class(pattern: &[u8], value: &[u8]) -> bool {
    let Some(end) = pattern.iter().position(|byte| *byte == b']') else {
        return !value.is_empty()
            && pattern[0] == value[0]
            && wildcard_matches(&pattern[1..], &value[1..]);
    };
    if value.is_empty() {
        return false;
    }
    let class = &pattern[1..end];
    let (negated, class) = class
        .strip_prefix(b"!")
        .map_or((false, class), |class| (true, class));
    let mut matched = false;
    let mut index = 0;
    while index < class.len() {
        if index + 2 < class.len() && class[index + 1] == b'-' {
            matched |= (class[index]..=class[index + 2]).contains(&value[0]);
            index += 3;
        } else {
            matched |= class[index] == value[0];
            index += 1;
        }
    }
    (matched != negated) && wildcard_matches(&pattern[end + 1..], &value[1..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_DIRECTORY: AtomicU64 = AtomicU64::new(1);

    #[test]
    fn reads_concrete_hosts_and_recursive_includes() {
        let directory = env::temp_dir().join(format!(
            "multihost-monitor-ssh-config-{}-{}",
            std::process::id(),
            TEST_DIRECTORY.fetch_add(1, Ordering::Relaxed)
        ));
        let ssh_dir = directory.join(".ssh");
        let included_dir = ssh_dir.join("config.d");
        fs::create_dir_all(&included_dir).unwrap();
        fs::write(
            ssh_dir.join("config"),
            "Host direct second # comment\nInclude config.d/*.conf\nHost *.example !excluded\n",
        )
        .unwrap();
        fs::write(
            included_dir.join("work.conf"),
            "Host included\nInclude config.d/nested\n",
        )
        .unwrap();
        fs::write(included_dir.join("nested"), "Host nested\n").unwrap();

        assert_eq!(
            hosts_from_config(&ssh_dir.join("config"), &ssh_dir),
            vec!["direct", "included", "nested", "second"]
        );

        fs::remove_file(included_dir.join("nested")).unwrap();
        fs::remove_file(included_dir.join("work.conf")).unwrap();
        fs::remove_file(ssh_dir.join("config")).unwrap();
        fs::remove_dir(included_dir).unwrap();
        fs::remove_dir(ssh_dir).unwrap();
        fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn wildcard_matching_supports_openssh_include_patterns() {
        assert!(wildcard_matches(b"*.conf", b"hosts.conf"));
        assert!(wildcard_matches(b"host[0-9]?", b"host42"));
        assert!(!wildcard_matches(b"host[!0-9]", b"host4"));
    }
}
