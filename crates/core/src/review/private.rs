//! Files that are there to hold secrets.

use super::lex::name;

/// Whether the file at `path` holds passwords or keys by its kind, so that
/// nothing in it is to be passed on, whatever it looks like.
pub fn holds_secrets(path: &str) -> bool {
    const NAMES: &[&str] = &[
        ".envrc",
        ".flaskenv",
        ".dev.vars",
        ".npmrc",
        ".yarnrc",
        ".yarnrc.yml",
        ".pypirc",
        ".netrc",
        "_netrc",
        ".pgpass",
        "pgpass.conf",
        ".my.cnf",
        ".mylogin.cnf",
        ".git-credentials",
        ".htpasswd",
        ".htdigest",
        ".dockercfg",
        ".dockerconfigjson",
        ".s3cfg",
        ".boto",
        ".passwd-s3fs",
        ".smbcredentials",
        ".vault-token",
        ".vault_pass",
        ".vault_pass.txt",
        ".terraformrc",
        "terraform.rc",
        ".rediscli_auth",
        ".esmtprc",
        ".msmtprc",
        ".fetchmailrc",
        "auth.json",
        "auth.toml",
        "kubeconfig",
        "wp-config.php",
        "local.settings.json",
        "google-services.json",
        "googleservice-info.plist",
        "key.properties",
        "keystore.properties",
        "signing.properties",
        "gradle.properties",
        "nuget.config",
        "shadow",
        "sasl_passwd",
        "env",
        ".sentryclirc",
        ".clasprc.json",
        ".databrickscfg",
        ".pgservice.conf",
        ".pg_service.conf",
        ".odbc.ini",
        "rclone.conf",
        "wg0.conf",
        "settings-security.xml",
        "token",
        "token.txt",
        ".token",
        "apikey",
        "apikey.txt",
        "api_key",
        "api_key.txt",
        "api-key.txt",
    ];
    const ENDS: &[&str] = &[
        "env",
        "pem",
        "key",
        "p8",
        "p12",
        "pfx",
        "pkcs12",
        "jks",
        "keystore",
        "bks",
        "kdb",
        "kdbx",
        "ppk",
        "gpg",
        "pgp",
        "asc",
        "agekey",
        "keytab",
        "ovpn",
        "tfstate",
        "tfvars",
        "mobileprovision",
        "publishsettings",
        "rdp",
        "secret",
        "secrets",
        "password",
        "credentials",
        "creds",
        "token",
    ];
    // Any other end says that it is code: `secrets.rs` is about them.
    const DATA: &[&str] = &[
        "",
        "json",
        "yaml",
        "yml",
        "toml",
        "ini",
        "cfg",
        "conf",
        "config",
        "txt",
        "xml",
        "csv",
        "properties",
        "plist",
    ];
    const CODE: &[&str] = &[
        "js", "jsx", "ts", "tsx", "mjs", "cjs", "vue", "svelte", "rs", "py", "go", "rb", "php",
        "java", "kt", "swift", "scala", "cs", "fs", "c", "h", "cc", "cpp", "hpp", "ex", "exs",
        "erl", "dart", "lua", "zig", "nix", "md", "html", "css", "svg", "png",
    ];
    const FOLDERS: &[&str] = &[
        "/.ssh/",
        "/.gnupg/",
        "/.aws/",
        "/.azure/",
        "/.kube/",
        "/.docker/",
        "/.secrets/",
        "/.envs/",
        "/.config/gcloud/",
        "/run/secrets/",
    ];
    const KEYS: &[&str] = &["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519", "id_xmss"];
    const ABOUT: &[&str] = &[
        "secret",
        "secrets",
        "credential",
        "credentials",
        "creds",
        "password",
        "passwords",
        "passwd",
        "htpasswd",
    ];
    let path = format!("/{}", path.replace('\\', "/").to_lowercase());
    let file = name(&path);
    if file.ends_with(".pub") {
        return false;
    }
    if FOLDERS.iter().any(|f| path.contains(f)) {
        return true;
    }
    let mut words = file.split(|c: char| !c.is_ascii_alphanumeric());
    // Not `test`: those have real ones often enough.
    if words.any(|w| ["example", "sample", "template", "dist", "defaults"].contains(&w)) {
        return false;
    }
    if file == ".env" || file.starts_with(".env.") || file.starts_with(".env-") {
        return true;
    }
    // `env.production`, `env-local.txt`, not `env.ts`
    let after = file
        .strip_prefix("env")
        .filter(|r| r.starts_with(['.', '-', '_']));
    if after.is_some_and(|r| {
        let end = r.rsplit_once('.').map_or("", |(_, e)| e);
        !CODE.contains(&end)
    }) {
        return true;
    }
    // `terraform.tfstate.backup`, `server.key.bak`
    let copy = ["bak", "backup", "old", "orig", "save", "swp"];
    let file = match file.rsplit_once('.') {
        Some((f, end)) if copy.contains(&end) => f,
        _ => file.trim_end_matches('~'),
    };
    let (stem, end) = file.rsplit_once('.').unwrap_or((file, ""));
    let about = |w: &str| ABOUT.contains(&w);
    NAMES.contains(&file)
        || ENDS.contains(&end)
        || (DATA.contains(&end)
            && (stem.split(|c: char| !c.is_ascii_alphanumeric()).any(about)
                || KEYS.iter().any(|k| stem.starts_with(k))
                || stem.replace(['-', '_'], "").contains("serviceaccount")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_for_secrets_and_others() {
        for f in [
            ".env",
            "a/.env.local",
            "a\\.env.test",
            "prod.env",
            ".npmrc",
            "home/.netrc",
            ".pgpass",
            "certs/server.key",
            "certs/server.pem",
            "server.key.bak",
            ".ssh/config",
            "home/.aws/credentials",
            "id_ed25519",
            "deploy/id_rsa",
            "config/credentials.json",
            "config/master.key",
            "k8s/db-secret.yaml",
            "secrets.toml",
            "client_secret_1.json",
            "Passwords.txt",
            "my-service-account-1.json",
            "infra/terraform.tfstate.backup",
            "infra/prod.tfvars",
            "env.production",
            "deploy/env.local",
            "env-staging",
            "env.prod.txt",
            ".envs/.production/.django",
            "api_key.txt",
            "db.password",
            "release.jks",
        ] {
            assert!(holds_secrets(f), "{f}");
        }
        for f in [
            ".env.example",
            "a/.env.sample",
            ".env.template",
            "src/environment.rs",
            "src/env.ts",
            "src/env.d.ts",
            "env.example",
            "src/env_logger.rs",
            "environment.yml",
            "src/secrets.rs",
            "src/password_form.tsx",
            "docs/credentials.md",
            "id_ed25519.pub",
            ".ssh/id_rsa.pub",
            "src/keys.rs",
            "keyboard.json",
            "package.json",
            "prod.tfvars.example",
        ] {
            assert!(!holds_secrets(f), "{f}");
        }
    }
}
