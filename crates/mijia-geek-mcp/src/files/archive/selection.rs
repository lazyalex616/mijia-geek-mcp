use super::*;

type Parsed<T> = std::result::Result<T, &'static str>;
const USAGE: &str =
    "invalid snapshot arguments; select one room, one exact device ID or repeat --rule ID";
#[derive(Default, Debug)]
pub(super) enum Filter {
    #[default]
    All,
    Room(String),
    Device(String),
    Rules(BTreeSet<String>),
}
impl Filter {
    pub(super) fn description(&self) -> Value {
        match self {
            Self::All => json!({"all":true}),
            Self::Room(n) => json!({"room":n}),
            Self::Device(id) => json!({"device":id}),
            Self::Rules(ids) => json!({"rules":ids}),
        }
    }
    pub(super) fn select(&self, data: &Value) -> Result<BTreeSet<String>> {
        let mut ids = BTreeSet::new();
        let devices = &data["snapshot"]["devices"];
        if matches!(self, Self::Room(_)) && !devices.is_object() {
            return Err(Error::Invalid(
                "no captured room mapping; select by rule or device ID",
            ));
        }
        for (id, image) in data["rules"].as_object().ok_or(BAD)? {
            let selected = match self {
                Self::All => true,
                Self::Rules(set) => set.contains(id),
                _ => devices_in(image)?.iter().any(|did| match self {
                    Self::Room(name) => devices[*did]["room"] == name.as_str(),
                    Self::Device(id) => *did == id,
                    _ => false,
                }),
            };
            if selected {
                ids.insert(id.clone());
            }
        }
        Ok(ids)
    }
    pub(super) fn require(&self, ids: &BTreeSet<String>) -> Result<()> {
        if (!matches!(self, Self::All) && ids.is_empty())
            || matches!(self,Self::Rules(wanted) if wanted!=ids)
        {
            return Err(Error::Invalid(
                "no matching captured rule or incomplete explicit selection",
            ));
        }
        Ok(())
    }
}
pub(super) fn devices_in(image: &Value) -> Result<BTreeSet<&str>> {
    Ok(image["graph"]["nodes"]
        .as_array()
        .ok_or(BAD)?
        .iter()
        .filter_map(|n| n["props"]["did"].as_str())
        .collect())
}

pub struct Command {
    action: String,
    path: PathBuf,
    second: Option<String>,
    filter: Filter,
    plan: Option<String>,
}
impl Command {
    pub(in crate::files) fn verifying(&self) -> bool {
        self.action == "verify"
    }
    pub(in crate::files) fn parse(verb: &str, args: &[String]) -> Parsed<Option<Self>> {
        if !matches!(
            verb,
            "snapshot" | "snapshots" | "verify" | "repair" | "changes" | "recover"
        ) {
            return Ok(None);
        }
        let mut filter = Filter::All;
        let mut items = vec![];
        let (mut execution, mut plan, mut output) = (None, None, false);
        let mut it = args.iter();
        let select = matches!(verb, "snapshot" | "changes" | "recover");
        let writable = matches!(verb, "recover" | "repair");
        while let Some(w) = it.next() {
            let mut val = || {
                it.next()
                    .filter(|s| !s.starts_with('-') && !s.trim().is_empty())
                    .ok_or(USAGE)
            };
            match w.as_str() {
                "--json" if !output => output = true,
                "--execute" | "--dry-run" if writable && execution.is_none() => {
                    execution = Some(w == "--execute")
                }
                "--plan" if writable && plan.is_none() => plan = Some(val()?.clone()),
                "--room" | "--device" if select && matches!(filter, Filter::All) => {
                    let s = val()?.clone();
                    filter = if w == "--room" {
                        Filter::Room(s)
                    } else {
                        Filter::Device(s)
                    };
                }
                "--rule" if select => {
                    let id = val()?;
                    check_id(id).map_err(|_| USAGE)?;
                    if matches!(filter, Filter::All) {
                        filter = Filter::Rules(BTreeSet::new());
                    }
                    let Filter::Rules(ref mut set) = filter else {
                        return Err(USAGE);
                    };
                    if !set.insert(id.clone()) {
                        return Err(USAGE);
                    }
                }
                x if !x.starts_with('-') && !x.trim().is_empty() => items.push(x),
                _ => return Err(USAGE),
            }
        }
        if (execution == Some(true)) != plan.is_some()
            || plan.as_deref().is_some_and(|v| !history::valid_key(v))
        {
            return Err("preview first, then supply --execute --plan DIGEST");
        }
        let (path, second) = match (verb, items.as_slice()) {
            ("snapshot", [path, name]) if bundle::valid_name(name) => {
                (*path, Some(name.to_string()))
            }
            ("snapshot", _) => return Err(USAGE),
            ("changes", [a, b]) => (*a, Some(b.to_string())),
            (_, [path]) => (*path, None),
            _ => return Err(USAGE),
        };
        Ok(Some(Self {
            action: verb.into(),
            path: path.into(),
            second,
            filter,
            plan,
        }))
    }
    pub(in crate::files) fn offline(&self) -> Result<Option<Value>> {
        Ok(Some(match (self.action.as_str(), self.second.as_deref()) {
            ("verify" | "snapshots", _) => maintenance::review(&self.path, false, None)?,
            ("repair", _) => maintenance::review(&self.path, true, self.plan.as_deref())?,
            ("changes", Some(other)) => {
                recovery::offline(&self.path, Path::new(other), &self.filter)?
            }
            _ => return Ok(None),
        }))
    }
    pub(in crate::files) async fn run(&self, c: &dyn Tools, hub: &str) -> Result<Value> {
        match self.action.as_str() {
            "snapshot" => {
                bundle::capture(
                    c,
                    hub,
                    &self.path,
                    &format!("snap-{}", self.second.as_deref().ok_or(BAD)?),
                    &self.filter,
                )
                .await
            }
            "changes" => recovery::compare(c, hub, &self.path, &self.filter).await,
            "recover" => {
                recovery::recover(c, hub, &self.path, &self.filter, self.plan.as_deref()).await
            }
            _ => Err(BAD),
        }
    }
}
