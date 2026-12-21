//! Host-local capability issuer. No token value ever goes to a terminal.
use mijia_mcp::http::access::{self, Grant, Policy, private};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use std::{
    env,
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;
type Result<T> = std::result::Result<T, &'static str>;
const IO: &str = "Private access directory, policy or output file unavailable";
const INVALID: &str = "Invalid access command or policy. See docs/access.md";
const SECRET: &str =
    "Use an unused absolute --out file in a private directory, or rotate the matching key";
const NO_GRANT: &str = "Named grant does not exist or failed validation";
const HELP: &str = "mijia access template [reader|reviewer|editor|controller|events]\nmijia access list [--expiring DAYS] | homes | audit [--client NAME] [--limit 1..1000]\nmijia access issue NAME POLICY.json --out FILE [--execute]\nmijia access rotate NAME --out FILE [--if-expiring DAYS] [--policy POLICY.json] [--execute]\nmijia access revoke NAME [--execute]\nOn the server, set MIJIA_ACCESS_DIR to an existing private directory. Tokens are written only to the private --out file.";

fn staged(path: &Path, data: &[u8]) -> Result<NamedTempFile> {
    let dir = path.parent().ok_or(IO)?;
    let mut tmp = NamedTempFile::new_in(dir).map_err(|_| IO)?;
    if !private(tmp.path(), false) {
        return Err(IO);
    }
    tmp.write_all(data).map_err(|_| IO)?;
    tmp.as_file().sync_all().map_err(|_| IO)?;
    Ok(tmp)
}
fn issue(
    policy: &Policy,
    name: &str,
    path: &Path,
    dir: &Path,
    old: Option<&Grant>,
) -> Result<Value> {
    let mut bytes = Zeroizing::new([0u8; 32]);
    SystemRandom::new().fill(&mut *bytes).map_err(|_| IO)?;
    let mut secret = Zeroizing::new(format!("mg1.{name}."));
    secret.reserve(64);
    use std::fmt::Write as _;
    for b in bytes.iter() {
        write!(&mut *secret, "{b:02x}").map_err(|_| IO)?;
    }
    let ts = access::now();
    let grant = Grant {
        name: name.into(),
        policy: policy.clone(),
        issued_at: ts,
        expires_at: ts + policy.expires_in_days as u64 * 86400,
        digest: access::digest(secret.as_bytes()),
    };
    if !grant.valid() {
        return Err(INVALID);
    }
    let file = dir.join(format!("{name}.grant.json"));
    let out = staged(path, secret.as_bytes())?;
    let meta = staged(&file, &serde_json::to_vec(&grant).map_err(|_| IO)?)?;
    let prior = if path.try_exists().map_err(|_| SECRET)? {
        let data = access::read_private(path, 1024).ok_or(SECRET)?;
        if old.is_none_or(|g| g.digest != access::digest(&data)) {
            return Err(SECRET);
        }
        out.persist(path).map_err(|_| IO)?;
        Some(data)
    } else {
        out.persist_noclobber(path).map_err(|_| IO)?;
        None
    };
    let ok = if old.is_some() {
        meta.persist(&file).is_ok()
    } else {
        meta.persist_noclobber(&file).is_ok()
    };
    if !ok {
        if let Some(data) = prior {
            staged(path, &data)?.persist(path).map_err(
                |_| "Rotation interrupted. Restore credential through the owner profile.",
            )?;
        }
        return Err("Grant not activated. Check the selected access directory.");
    }
    Ok(
        json!({"applied":true,"name":name,"issuedAt":grant.issued_at,"expiresAt":grant.expires_at,"rotated":old.is_some(),"credentialWritten":true}),
    )
}
fn read_policy(path: &Path) -> Result<Policy> {
    let meta = path.symlink_metadata().map_err(|_| IO)?;
    if !meta.is_file() || meta.len() > 16384 {
        return Err(IO);
    }
    let mut bytes = vec![];
    fs::File::open(path)
        .map_err(|_| IO)?
        .take(16385)
        .read_to_end(&mut bytes)
        .map_err(|_| IO)?;
    if bytes.len() > 16384 {
        return Err(INVALID);
    }
    let p: Policy = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
    if p.valid() { Ok(p) } else { Err(INVALID) }
}
fn admin(dir: &Path, name: &str, op: &str, apply: impl FnOnce() -> Result<Value>) -> Result<Value> {
    let reason = match env::var("MIJIA_CHANGE_REASON") {
        Ok(code) if access::reason_code(&code) => code,
        Err(env::VarError::NotPresent) => String::new(),
        _ => return Err(INVALID),
    };
    let id = access::admin_audit(dir, name, op, None, &reason).ok_or(IO)?;
    let mut result = apply()?;
    result["auditComplete"] =
        json!(access::admin_audit(dir, name, op, Some(&id), &reason).is_some());
    Ok(result)
}
fn change(dir: &Path, words: &[&str], apply: bool) -> Result<Value> {
    let [op, name, tail @ ..] = words else {
        return Err(INVALID);
    };
    if !access::valid_name(name) {
        return Err(INVALID);
    }
    let mut options = OpenOptions::new();
    let lock = dir.join(".access.lock");
    if lock.try_exists().map_err(|_| IO)? && !private(&lock, false) {
        return Err(IO);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let _guard = if apply {
        let f = options
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock)
            .map_err(|_| IO)?;
        f.try_lock().map_err(|_| "Access administration busy")?;
        Some(f)
    } else {
        None
    };
    let file = dir.join(format!("{name}.grant.json"));
    let existing = Grant::load(dir, name);
    if *op == "revoke" && tail.is_empty() {
        existing.ok_or(NO_GRANT)?;
        let result = json!({"name":name,"applied":apply,"operation":"revoke","existingTokenFilesRetained":true});
        if !apply {
            return Ok(result);
        }
        return admin(dir, name, op, || {
            fs::remove_file(file).map_err(|_| IO)?;
            Ok(result)
        });
    }
    let (policy, path, when) = match (*op, tail) {
        ("issue", [config, "--out", file_name]) => {
            if file.try_exists().map_err(|_| IO)? {
                return Err("Name in use. Rotate or revoke first.");
            }
            if access::list(dir).ok_or(IO)?.len() >= 32 {
                return Err("Maximum 32 clients");
            }
            (read_policy(Path::new(config))?, Path::new(file_name), None)
        }
        ("rotate", ["--out", file_name, flags @ ..]) => {
            let g = existing.as_ref().ok_or(NO_GRANT)?;
            let mut days = None;
            let mut replacement = None;
            for pair in flags.chunks(2) {
                match pair {
                    ["--if-expiring", d] if days.is_none() => {
                        days = Some(
                            d.parse::<u32>()
                                .ok()
                                .filter(|d| *d > 0 && *d < g.policy.expires_in_days)
                                .ok_or(INVALID)?,
                        )
                    }
                    ["--policy", path] if replacement.is_none() => {
                        replacement = Some(read_policy(Path::new(path))?)
                    }
                    _ => return Err(INVALID),
                }
            }
            let policy = replacement.unwrap_or_else(|| g.policy.clone());
            if days.is_some_and(|d| d >= policy.expires_in_days) {
                return Err(INVALID);
            }
            (policy, Path::new(file_name), days)
        }
        _ => return Err(INVALID),
    };
    if !path.is_absolute()
        || !path.parent().is_some_and(|p| private(p, true))
        || path.file_name().and_then(|n| n.to_str()).is_none_or(|n| {
            n.starts_with('.') || n.ends_with(".json") || n.ends_with(".jsonl") || n.contains(':')
        })
    {
        return Err(SECRET);
    }
    let occupied = path.try_exists().map_err(|_| IO)?;
    if occupied {
        let old = existing.as_ref().ok_or(SECRET)?;
        if access::digest(&access::read_private(path, 1024).ok_or(SECRET)?) != old.digest {
            return Err(SECRET);
        }
    }
    if let Some(days) = when {
        if !occupied {
            return Err(SECRET);
        }
        if existing.as_ref().ok_or(NO_GRANT)?.expires_at > access::now() + days as u64 * 86400 {
            return Ok(json!({"applied":false,"name":name,"operation":op,"notDue":true}));
        }
    }
    if !apply {
        return Ok(
            json!({"applied":false,"operation":op,"name":name,"days":policy.expires_in_days,"permissions":policy.permissions,
        "devices":policy.devices.len(),"rooms":policy.rooms.len(),"properties":policy.properties.len(),"replacesFile":occupied,
        "requireReason":policy.require_reason,"policyChanged":existing.as_ref().is_some_and(|g|g.policy!=policy)}),
        );
    }
    admin(dir, name, op, || {
        issue(&policy, name, path, dir, existing.as_ref())
    })
}
fn inspect(dir: &Path, words: &[&str], apply: bool) -> Result<Value> {
    if !private(dir, true) {
        return Err(IO);
    }
    match words {
        ["list", tail @ ..] if !apply => {
            let until = match tail {
                [] => u64::MAX,
                ["--expiring", days] => {
                    access::now()
                        + days
                            .parse::<u64>()
                            .ok()
                            .filter(|d| *d <= 365)
                            .ok_or(INVALID)?
                            * 86400
                }
                _ => return Err(INVALID),
            };
            let items = access::list(dir).ok_or(IO)?;
            let recent = access::audit_tail(dir, 50000).ok_or(IO)?;
            let clients=items.iter().filter(|g|g.expires_at<=until).map(|g|{
                let last=recent.iter().find(|r|!r["operation"].as_str().is_some_and(|s|s.starts_with("access_"))&&r["client"]==g.name&&r["at"].as_u64().is_some_and(|t|t>=g.issued_at));
                json!({"name":g.name,"permissions":g.policy.permissions,"issuedAt":g.issued_at,"expiresAt":g.expires_at,"active":g.active(),
                    "expiresInSeconds":g.expires_at.saturating_sub(access::now()),"expired":g.expires_at<=access::now(),
                    "requireReason":g.policy.require_reason,
                    "devices":g.policy.devices.len(),"rooms":g.policy.rooms.len(),"properties":g.policy.properties.len(),"lastObservedAt":last.map(|r|&r["at"])})
            }).collect::<Vec<_>>();
            Ok(json!({"clients":clients,"ownerUnchanged":true}))
        }
        ["audit", tail @ ..] if !apply => {
            let (mut limit, mut client) = (None, None);
            for pair in tail.chunks(2) {
                match pair {
                    ["--limit", n] if limit.is_none() => {
                        limit = Some(
                            n.parse::<usize>()
                                .ok()
                                .filter(|v| (1..=1000).contains(v))
                                .ok_or(INVALID)?,
                        )
                    }
                    ["--client", name]
                        if client.is_none() && (*name == "owner" || access::valid_name(name)) =>
                    {
                        client = Some(*name)
                    }
                    _ => return Err(INVALID),
                }
            }
            Ok(json!({"records":access::client_audit(dir,limit.unwrap_or(50),client).ok_or(IO)?}))
        }
        _ => change(dir, words, apply),
    }
}
fn template(opts: &[&str]) -> Result<Value> {
    let policy = match opts {
        [] => return Ok(json!({"templates":["reader","reviewer","editor","controller","events"]})),
        ["reader"] => json!({"permissions":["read"],"expiresInDays":30}),
        ["reviewer"] => json!({"permissions":["read","preview"],"expiresInDays":14}),
        ["editor"] => {
            json!({"permissions":["read","preview","rules"],"expiresInDays":7,"requireReason":true})
        }
        ["controller"] => {
            json!({"permissions":["read","preview","control"],"devices":["replace-with-did"],"properties":["2/1"],"expiresInDays":14})
        }
        ["events"] => {
            json!({"permissions":["read","events"],"devices":["replace-with-did"],"expiresInDays":30})
        }
        _ => return Err(INVALID),
    };
    Ok(policy)
}
fn parse(args: &[String]) -> Result<Value> {
    let mut words = vec![];
    let mut execute = None;
    for w in args.iter().skip(1) {
        match w.as_str() {
            "--json" => {}
            "--dry-run" | "--execute" if execute.is_none() => execute = Some(w == "--execute"),
            "--help" | "-h" => return Ok(json!({"usage":HELP})),
            "--dry-run" | "--execute" => return Err(INVALID),
            k => words.push(k),
        }
    }
    if let ["template", tail @ ..] = words.as_slice() {
        return if execute.is_none() {
            template(tail)
        } else {
            Err(INVALID)
        };
    }
    if words == ["homes"] && execute.is_none() {
        return crate::profile::homes().map_err(|_| IO);
    }
    let dir = env::var_os("MIJIA_ACCESS_DIR")
        .map(PathBuf::from)
        .ok_or("Set MIJIA_ACCESS_DIR on the server")?;
    inspect(&dir, &words, execute == Some(true))
}
pub(crate) fn run(args: &[String]) -> std::result::Result<(), String> {
    match parse(args) {
        Ok(v) => {
            println!("{v}");
            Ok(())
        }
        Err(e) if args.iter().any(|a| a == "--json") => {
            Err(json!({"error":{"code":"access","message":e}}).to_string())
        }
        Err(e) => Err(e.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn templates_are_offline_finite_and_never_allow_deletion() {
        for name in template(&[]).unwrap()["templates"].as_array().unwrap() {
            let t = parse(&[
                "access".into(),
                "template".into(),
                name.as_str().unwrap().into(),
            ])
            .unwrap();
            assert!(serde_json::from_value::<Policy>(t.clone()).unwrap().valid());
            assert!(
                !t["permissions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|p| p == "delete")
            );
        }
        assert!(template(&["admin"]).is_err())
    }
    #[test]
    fn grant_lifecycle_never_prints_material_or_overwrites_other_files() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let policy = dir.join("policy.json");
        let token = dir.join("test.key");
        let key = token.to_str().unwrap();
        fs::write(
            &policy,
            r#"{"permissions":["read","control"],"devices":["private-id"],"expiresInDays":10}"#,
        )
        .unwrap();
        let issue = ["issue", "fixture", policy.to_str().unwrap(), "--out", key];
        assert_eq!(inspect(dir, &issue, false).unwrap()["applied"], false);
        assert!(!token.exists());
        let created = inspect(dir, &issue, true).unwrap();
        let initial = fs::read_to_string(&token).unwrap();
        assert!(!created.to_string().contains(&initial));
        assert!(inspect(dir, &issue, true).is_err());
        let listed = inspect(dir, &["list"], false).unwrap().to_string();
        assert!(!listed.contains(&initial) && !listed.contains("private-id"));
        let auto = ["rotate", "fixture", "--out", key, "--if-expiring", "2"];
        assert_eq!(inspect(dir, &auto, true).unwrap()["notDue"], true);
        let rotate = ["rotate", "fixture", "--out", key];
        let editor = template(&["editor"]).unwrap();
        fs::write(&policy, editor.to_string()).unwrap();
        let upgrade = [
            "rotate",
            "fixture",
            "--out",
            key,
            "--policy",
            policy.to_str().unwrap(),
        ];
        assert_eq!(
            inspect(dir, &upgrade, false).unwrap()["policyChanged"],
            true
        );
        assert_eq!(inspect(dir, &upgrade, true).unwrap()["auditComplete"], true);
        assert!(Grant::load(dir, "fixture").unwrap().policy.require_reason);
        assert_eq!(
            inspect(dir, &["list", "--expiring", "8"], false).unwrap()["clients"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            inspect(dir, &["list", "--expiring", "1"], false).unwrap()["clients"],
            json!([])
        );
        let events = inspect(
            dir,
            &["audit", "--client", "fixture", "--limit", "2"],
            false,
        )
        .unwrap();
        assert_eq!(events["records"][0]["operation"], "access_rotate");
        assert_eq!(
            events["records"][0]["operationId"],
            events["records"][1]["operationId"]
        );
        assert_eq!(
            inspect(dir, &["audit", "--client", "other"], false).unwrap()["records"],
            json!([])
        );
        inspect(dir, &rotate, true).unwrap();
        assert_ne!(initial, fs::read_to_string(&token).unwrap());
        fs::write(&token, b"foreign").unwrap();
        assert!(inspect(dir, &rotate, true).is_err());
        assert_eq!(fs::read_to_string(&token).unwrap(), "foreign");
        inspect(dir, &["revoke", "fixture"], true).unwrap();
        assert!(access::list(dir).unwrap().is_empty());
    }
}
