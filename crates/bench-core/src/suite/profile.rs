//! Decide what each profile keeps, then build the files an arm starts with.
use super::{
    File, Refusal, Result,
    context::{AGENT_DIRS, Context, classify, private_key_header, sensitive_name},
    markdown::only_text,
    records::Id,
    strict,
    tree::{Content, Tree, covers, valid_path, valid_rule},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Standard comparison profiles in canonical order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Profile {
    /// No optional documentation, instructions, skills or memory.
    Bare,
    /// Documentation only. The baseline of every comparison.
    Ordinary,
    /// Documentation and all permitted customizations.
    Current,
}

/// `profile-components-1`. Everything that could make one arm differ from
/// another, including parts that cannot be reproduced.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    format: String,
    components: Vec<Component>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Component {
    component_id: Id,
    kind: Kind,
    state: State,
    /// Leaving it out could change the result.
    material: bool,
    /// Files or folders of the project.
    paths: Vec<String>,
    /// Frozen files for a fresh home directory.
    files: BTreeMap<String, Content>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Documentation,
    Instructions,
    Skill,
    Memory,
    Plugin,
    Hook,
    Mcp,
    Defaults,
    Permissions,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Available,
    /// Documentation that the project needs in order to build.
    Essential,
    /// The benchmark supplies the same substitute to every arm.
    Replaced,
    BlockedCredential,
    BlockedHost,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Disposition {
    Retained,
    Replaced,
    Dropped,
    Unknown,
}

/// File names that hold credentials for common agents and tools.
const CREDENTIALS: [&str; 8] = [
    "auth.json",
    "credentials.json",
    ".credentials.json",
    "oauth_creds.json",
    ".netrc",
    ".git-credentials",
    "id_rsa",
    "id_ed25519",
];

impl Component {
    /// Prompts, skills and memory. Text that an agent reads.
    fn custom(&self) -> bool {
        matches!(self.kind, Kind::Instructions | Kind::Skill | Kind::Memory)
    }

    fn valid(&self) -> std::result::Result<(), &'static str> {
        let documentation = self.kind == Kind::Documentation;
        let state = match self.state {
            State::Essential => documentation,
            // Plugins, hooks and services stay out until they can be mediated.
            State::Available => documentation || self.custom(),
            State::BlockedCredential | State::BlockedHost => !documentation,
            // No arm would get files of the project that belong to these. That
            // needs the same confirmation as any other blocked part.
            _ if !self.paths.is_empty() => false,
            State::Replaced => matches!(self.kind, Kind::Defaults | Kind::Permissions),
            State::Unknown => !documentation,
        };
        if !state {
            return Err("state");
        }
        let present = matches!(self.state, State::Available | State::Essential);
        if present && self.paths.is_empty() && self.files.is_empty() {
            return Err("empty");
        }
        if !self.files.is_empty() && !(self.custom() && self.state == State::Available) {
            return Err("home_file");
        }
        Ok(())
    }

    fn disposition(&self, profile: Profile) -> (Disposition, Option<&'static str>) {
        match self.state {
            State::Essential => (Disposition::Retained, Some("needed_to_build")),
            State::Replaced => (Disposition::Replaced, Some("same_in_every_arm")),
            State::BlockedCredential => (Disposition::Dropped, Some("needs_credential")),
            State::BlockedHost => (Disposition::Dropped, Some("needs_host_access")),
            State::Unknown => (Disposition::Unknown, Some("not_determined")),
            State::Available => match (self.custom(), profile) {
                (_, Profile::Current) | (false, Profile::Ordinary) => (Disposition::Retained, None),
                _ => (Disposition::Dropped, Some("outside_profile")),
            },
        }
    }
    fn retained(&self, profile: Profile) -> bool {
        self.disposition(profile).0 == Disposition::Retained
    }
}

/// Every file that an agent might load and that no component owns. Decoding
/// stops at the first one, but a person has to decide about all of them.
pub fn unreviewed(components: &[u8], tree: &Tree) -> Result<Vec<String>> {
    let document: Document = strict::typed(&strict::import(components)?, "components")?;
    let rules: Vec<_> = document.components.iter().flat_map(|c| &c.paths).collect();
    let open =
        |path: &&String| classify(path).is_some() && !rules.iter().any(|rule| covers(rule, path));
    Ok(tree.files().keys().filter(open).cloned().collect())
}

/// The kind of component that a file for the home directory belongs to. Only
/// Markdown in the folder of a known agent is accepted. Discovery reports more
/// names, because a person decides about those.
fn home_kind(path: &str) -> Option<Kind> {
    let parts: Vec<_> = path.split('/').collect();
    let (name, folders) = parts.split_last()?;
    let text = name.ends_with(".md") || name.ends_with(".mdc");
    if !text || !AGENT_DIRS.contains(folders.first()?) || classify(path) != Some(Context::Agent) {
        return None;
    }
    let memory = |part: &&str| matches!(*part, "memory" | "memories");
    match folders[1..] {
        ["skills"] => None,
        ["skills", ..] => Some(Kind::Skill),
        ref rest if rest.iter().any(memory) => Some(Kind::Memory),
        _ => Some(Kind::Instructions),
    }
}

/// Reviewed components and the project files that each of them owns.
pub(super) struct Components {
    pub(super) document: Value,
    rows: Vec<Component>,
    owners: BTreeMap<String, usize>,
    home: BTreeMap<String, (usize, File)>,
}

impl Components {
    pub(super) fn decode(bytes: &[u8], tree: &Tree) -> Result<Self> {
        let document = strict::import(bytes)?;
        let typed: Document = strict::typed(&document, "components")?;
        if typed.format != "profile-components-1" {
            return Err(Refusal::Format("components"));
        }
        let rows = typed.components;
        let mut names = BTreeSet::new();
        let mut owners = BTreeMap::new();
        let mut home = BTreeMap::new();
        for (row, component) in rows.iter().enumerate() {
            let refuse = |reason| Refusal::Component(component.component_id.to_string(), reason);
            if !names.insert(&component.component_id) {
                return Err(refuse("duplicate"));
            }
            component.valid().map_err(refuse)?;
            for rule in &component.paths {
                let mut matched = false;
                for path in tree.files().keys().filter(|path| covers(rule, path)) {
                    matched = true;
                    if owners.insert(path.clone(), row).is_some() {
                        return Err(refuse("claimed_twice"));
                    }
                }
                if !matched || !valid_rule(rule) {
                    return Err(refuse("path"));
                }
            }
            for (path, content) in &component.files {
                if !valid_path(path) {
                    return Err(Refusal::Path(path.clone()));
                }
                let file = content.decode()?;
                let name = path.rsplit('/').next().unwrap_or_default();
                if sensitive_name(name)
                    || CREDENTIALS.contains(&name)
                    || private_key_header(file.bytes())
                {
                    return Err(refuse("credential"));
                }
                // Settings, hooks and shell profiles could start programs.
                let known = home_kind(path) == Some(component.kind);
                let text = std::str::from_utf8(file.bytes()).unwrap_or("\0");
                if !known || text.contains('\0') || file.exec() {
                    return Err(refuse("home_file"));
                }
                if !only_text(text) {
                    return Err(refuse("settings"));
                }
                if home.insert(path.clone(), (row, file)).is_some() {
                    return Err(refuse("claimed_twice"));
                }
            }
        }
        // Check the whole overlay, even if no selected arm uses it.
        let files = home
            .iter()
            .map(|(p, (_, f)): (&String, &(usize, File))| (p.clone(), f.clone()));
        Tree::new(files.collect())?;
        // A chain is one component, or all ordinary source. Checking each
        // edge also covers unclassified aliases and intermediate links.
        for (path, dest) in &tree.links {
            if owners.get(path) != owners.get(dest) {
                return Err(Refusal::Link(
                    path.clone(),
                    "Assign the link and its target to the same component.",
                ));
            }
        }
        for (path, row) in &owners {
            let owner = &rows[*row];
            let file = &tree.files()[path];
            if file.target().is_some() {
                continue; // The owner also claims the file that holds the text.
            }
            let text = std::str::from_utf8(file.bytes()).unwrap_or("\0");
            let loaded = owner.custom() && owner.state == State::Available;
            if loaded && (text.contains('\0') || !only_text(text)) {
                return Err(Refusal::Component(
                    owner.component_id.to_string(),
                    "settings",
                ));
            }
        }
        // Someone has to decide about every file that an agent might load.
        for path in tree.files().keys() {
            let Some(context) = classify(path) else {
                continue;
            };
            let Some(owner) = owners.get(path).map(|row| &rows[*row]) else {
                return Err(Refusal::Unreviewed(path.clone()));
            };
            let documentation = owner.kind == Kind::Documentation;
            let reason = match context {
                Context::Agent if documentation => "agent_file",
                Context::Runtime if documentation || owner.custom() => "runtime_file",
                _ => continue,
            };
            return Err(Refusal::Component(owner.component_id.to_string(), reason));
        }
        Ok(Self {
            document,
            rows,
            owners,
            home,
        })
    }

    pub(super) fn home(&self) -> impl Iterator<Item = (&str, &[u8])> {
        let files = self.home.iter();
        files.map(|(path, (_, file))| (path.as_str(), file.bytes()))
    }

    fn material(&self, wanted: impl Fn(State) -> bool) -> Vec<String> {
        let rows = self.rows.iter().filter(|c| c.material && wanted(c.state));
        let mut names: Vec<_> = rows.map(|c| c.component_id.to_string()).collect();
        names.sort();
        names
    }
    /// Material parts of the current setup that no arm can include.
    pub(super) fn blocked(&self) -> Vec<String> {
        self.material(|state| matches!(state, State::BlockedCredential | State::BlockedHost))
    }
    pub(super) fn unknown(&self) -> Vec<String> {
        self.material(|state| state == State::Unknown)
    }
    /// Files and folders of the project that some selected arm lacks.
    pub(super) fn managed(&self, profiles: &BTreeSet<Profile>) -> Vec<String> {
        let missing = |row: &&Component| !profiles.iter().all(|p| row.retained(*p));
        let rows = self.rows.iter().filter(missing);
        rows.flat_map(|row| row.paths.clone()).collect()
    }

    pub(super) fn start(&self, tree: &Tree, profile: Profile) -> Result<Start> {
        let kept = |row: &usize| self.rows[*row].retained(profile);
        let source = tree.files().iter();
        let source = source.filter(|(path, _)| self.owners.get(*path).is_none_or(kept));
        let home = self.home.iter().filter(|(_, (row, _))| kept(row));
        Ok(Start {
            source: Tree::new(source.map(|(p, f)| (p.clone(), f.clone())).collect())?,
            home: Tree::new(home.map(|(p, (_, f))| (p.clone(), f.clone())).collect())?,
        })
    }
    /// The visible difference between one arm and the others.
    pub(super) fn describe(&self, arm: &str, profile: Profile, start: &Start) -> Value {
        let row = |component: &Component| {
            let (disposition, reason) = component.disposition(profile);
            let row = json!({"disposition":disposition,"reason":reason,
                "material":component.material,"kind":component.kind});
            (component.component_id.to_string(), row)
        };
        let format = if start.source.has_links() {
            "profile-2"
        } else {
            "profile-1"
        };
        json!({"format":format,"arm_id":arm,"source_digest":start.source.digest(),
            "home_digest":start.home.digest(),
            "components":self.rows.iter().map(row).collect::<BTreeMap<_, _>>()})
    }
}

/// The exact files that one arm starts with. Every trial gets its own copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Start {
    pub source: Tree,
    pub home: Tree,
}
