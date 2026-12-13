//! Two-layer skill resolution — ADR-124 D5.
//!
//! A skill has exactly two possible homes, and the split is the whole point
//! of the instance-writable layer (ADR-124):
//!
//! ```text
//! {package_dir}/skills/<name>/SKILL.md   package layer — shipped, read-only,
//!                                        REPLACED wholesale by an upgrade
//! {work_dir}/skills/<name>/SKILL.md      instance layer — the agent's own
//!                                        writable layer, PRESERVED by an
//!                                        upgrade, carried along on clone
//! ```
//!
//! The instance layer wins on a name collision: that is what makes "the agent
//! keeps iterating on a skill it was shipped with" possible without touching
//! the signed package. The package copy stays on disk untouched, so a later
//! package upgrade still delivers the shipped revision and simply dropping the
//! instance directory restores it.
//!
//! ## One parser, not two
//!
//! [`load_merged`] is the **only** reader surface for skills; it composes the
//! existing [`SkillRegistry::load_from_dir`] over both roots and records where
//! each resolved skill came from. There is deliberately no second SKILL.md
//! parser and no change to the parser itself — the merge is a layer on top of
//! it, so a frontmatter fix can never land in one path and miss the other
//! (the exact drift ADR-009 §V-A was written to prevent).
//!
//! ## The roots travel as one value
//!
//! [`SkillLayers`] is the data model: the two roots, plus the only two
//! spellings of `…/skills`. Readers hold *it*, not two loose `PathBuf`s, so
//! "read one root and forget the other" — the defect this module exists to fix
//! — is not expressible at a call site. It also owns the one degradation
//! policy ([`SkillLayers::load_or_default`]), so the four readers cannot drift
//! apart in how they handle a broken skills directory.
//!
//! Every reader routes through here: the `load_skill` tool, the three
//! `GET /agents/{id}/skills*` routes, the boot-time registry and the
//! Progressive-mode summary. A reader that calls `load_from_dir` directly sees
//! only half the agent's skills.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use acowork_core::workspace::SKILLS_DIR;
use serde::{Deserialize, Serialize};

use super::parser::{SkillDefinition, SkillParseError, SkillRegistry};

/// The layer a resolved skill came from.
///
/// Serialized as `"package"` / `"instance"` — this is the `origin` field of
/// the `GET /agents/{id}/skills` payload the Desktop panel renders, so the
/// variant→string mapping is part of the wire contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SkillOrigin {
    /// `{package_dir}/skills` — shipped in the `.bot` package. Read-only and
    /// replaced by a package upgrade; it cannot be uninstalled, only
    /// overridden by an instance-layer skill of the same name.
    Package,
    /// `{work_dir}/skills` — the instance's own writable layer. Survives a
    /// package upgrade; uninstallable by deleting the directory.
    Instance,
}

/// The pair of roots a skill can live under — the data model of the two-layer
/// model, and the only object readers touch.
///
/// Construct it once (at an HTTP/tool/boot boundary) and hand it down. Both
/// roots are required by construction: there is no way to say "resolve the
/// package layer only", which is precisely the bug ADR-124 D5 fixes.
#[derive(Debug, Clone)]
pub struct SkillLayers {
    package_dir: PathBuf,
    work_dir: PathBuf,
}

impl SkillLayers {
    /// `package_dir` is the agent's `.bot` package root; `work_dir` is the
    /// same instance's Runtime work dir (for a Node-installed agent,
    /// `{install_path}/workspace`). For an agent run straight from a source
    /// tree the two may coincide — the merge is indifferent.
    pub fn new(package_dir: impl Into<PathBuf>, work_dir: impl Into<PathBuf>) -> Self {
        Self {
            package_dir: package_dir.into(),
            work_dir: work_dir.into(),
        }
    }

    /// The `.bot` package root (read-only; where signed content lives).
    pub fn package_dir(&self) -> &Path {
        &self.package_dir
    }

    /// The instance's Runtime work dir (the `.bot`'s writable counterpart).
    pub fn work_dir(&self) -> &Path {
        &self.work_dir
    }

    /// `{package_dir}/skills` — the shipped layer.
    pub fn package_skills_dir(&self) -> PathBuf {
        self.package_dir.join(SKILLS_DIR)
    }

    /// `{work_dir}/skills` — the instance's own writable layer.
    pub fn instance_skills_dir(&self) -> PathBuf {
        self.work_dir.join(SKILLS_DIR)
    }

    /// Load and merge both layers. See [`load_merged`].
    pub fn load(&self) -> Result<MergedSkillRegistry, SkillParseError> {
        load_merged(self)
    }

    /// Load and merge both layers, degrading to "no skills" on a broken
    /// enumeration — the one degradation policy for every reader.
    ///
    /// A broken skills directory must never take the caller down with it: a
    /// missing `load_skill` tool entry or a 500 on the skills panel is worse
    /// than an empty list, and the on-disk files stay authoritative for the
    /// next attempt. The failure is logged with both roots so an operator can
    /// tell which layer broke.
    pub fn load_or_default(&self) -> MergedSkillRegistry {
        match self.load() {
            Ok(registry) => registry,
            Err(e) => {
                tracing::warn!(
                    package_dir = %self.package_dir.display(),
                    work_dir = %self.work_dir.display(),
                    error = %e,
                    "failed to load skill layers; continuing with no skills"
                );
                MergedSkillRegistry::default()
            }
        }
    }
}

/// Both skill layers resolved into one view, with each skill's origin.
///
/// Wraps a [`SkillRegistry`] (the merged result) plus an origin map keyed by
/// skill name. The registry is what the execution paths consume
/// ([`Self::into_registry`]); the origin map is what the read surfaces report.
///
/// The two structures are filled from **one** list in [`Self::from_resolved`],
/// so they cannot disagree — see [`Self::origin_of`].
#[derive(Debug, Clone, Default)]
pub struct MergedSkillRegistry {
    /// Merged definitions, instance layer already applied over the package
    /// layer.
    registry: SkillRegistry,
    /// Skill name → the layer the winning definition came from.
    origins: HashMap<String, SkillOrigin>,
}

impl MergedSkillRegistry {
    /// Merge a package-then-instance list, later entries replacing earlier
    /// ones of the same name.
    ///
    /// This is the only place `origins` and `registry` are written, and both
    /// are written from the same items — the invariant "every registered skill
    /// has an origin" holds by construction rather than by convention, so it
    /// cannot be broken by a future change that adds a layer or a filter above.
    fn from_resolved(resolved: Vec<(SkillDefinition, SkillOrigin)>) -> Self {
        let mut registry = SkillRegistry::new();
        let mut origins = HashMap::with_capacity(resolved.len());
        for (skill, origin) in resolved {
            // `register` replaces by name: this is where the instance layer
            // overrides the package layer, and it works because the instance
            // items come last in `resolved`.
            origins.insert(skill.name.clone(), origin);
            registry.register(skill);
        }
        debug_assert_eq!(
            origins.len(),
            registry.len(),
            "every merged skill must carry an origin"
        );
        Self { registry, origins }
    }

    /// The layer a **resolved** skill came from.
    ///
    /// Unreachable miss: `from_resolved` writes both structures from the same
    /// list. It must not degrade to a default, because the honest answer to
    /// "where did this come from?" is not "the package layer" — and a reader
    /// that gets `None` from [`Self::resolve`] would report a present skill as
    /// absent.
    fn origin_of(&self, name: &str) -> SkillOrigin {
        self.origins
            .get(name)
            .copied()
            .expect("every merged skill carries an origin")
    }

    /// Resolve one skill by name — the execution path (`/history` existence
    /// checks, chat `command` injection) that does not care about the layer.
    pub fn get(&self, name: &str) -> Option<&SkillDefinition> {
        self.registry.get(name)
    }

    /// Resolve one skill by name together with the layer it came from — the
    /// read path (`GET /agents/{id}/skills/{name}`, `load_skill`) that reports
    /// `origin`. Shares [`Self::origin_of`] with [`Self::entries`], so the
    /// detail and list views cannot report different layers for one skill.
    pub fn resolve(&self, name: &str) -> Option<(&SkillDefinition, SkillOrigin)> {
        let skill = self.registry.get(name)?;
        Some((skill, self.origin_of(&skill.name)))
    }

    /// Every resolved skill, **name-sorted**, paired with its origin.
    ///
    /// Sorted here rather than at the call site because the underlying
    /// `HashMap` iteration order is unstable: paging a `HashMap` made
    /// `?page=2` able to repeat `?page=1` before.
    pub fn entries(&self) -> Vec<(&SkillDefinition, SkillOrigin)> {
        let mut entries: Vec<(&SkillDefinition, SkillOrigin)> = self
            .registry
            .all_skills()
            .into_iter()
            .map(|skill| (skill, self.origin_of(&skill.name)))
            .collect();
        entries.sort_by(|a, b| a.0.name.cmp(&b.0.name));
        entries
    }

    /// Progressive-mode summary block (name + description, name-sorted).
    ///
    /// Delegates to the parser's own formatter so the summary and
    /// [`Self::entries`] cannot disagree about the skill set — and so there is
    /// exactly one place that defines the summary format.
    pub fn build_skill_summary(&self) -> String {
        self.registry.build_skill_summary()
    }

    /// The merged registry without origin bookkeeping — what the execution
    /// paths (boot registry, chat `command` resolution, prompt reload) store.
    pub fn into_registry(self) -> SkillRegistry {
        self.registry
    }
}

/// Load both skill layers and merge them, instance layer last (it wins).
///
/// The two roots come in as one [`SkillLayers`] value: a caller cannot resolve
/// half the model by accident.
///
/// Either `skills/` directory may be absent — an absent directory contributes
/// nothing, it is not an error (a freshly installed agent has no instance
/// layer yet).
///
/// Precedence: a skill present in **both** layers resolves to the instance
/// copy, and [`MergedSkillRegistry::resolve`] reports
/// [`SkillOrigin::Instance`] for it. The package file is not modified.
///
/// Errors only when a skills directory exists but cannot be enumerated — a
/// malformed individual SKILL.md is logged and skipped by the parser, exactly
/// as before.
pub fn load_merged(layers: &SkillLayers) -> Result<MergedSkillRegistry, SkillParseError> {
    // Same parser, called twice — not two parsers.
    let package_layer = SkillRegistry::load_from_dir(&layers.package_skills_dir())?;
    let instance_layer = SkillRegistry::load_from_dir(&layers.instance_skills_dir())?;

    // One list, ordered package-then-instance: the merge order and the origin
    // of every skill are decided here, once.
    let mut resolved: Vec<(SkillDefinition, SkillOrigin)> =
        Vec::with_capacity(package_layer.len() + instance_layer.len());
    for (layer, origin) in [
        (package_layer, SkillOrigin::Package),
        (instance_layer, SkillOrigin::Instance),
    ] {
        for skill in layer.all_skills() {
            resolved.push((skill.clone(), origin));
        }
    }

    Ok(MergedSkillRegistry::from_resolved(resolved))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Write `<root>/<name>/SKILL.md` with the given body, so a test can tell
    /// the two layers' copies apart.
    fn write_skill(root: &Path, name: &str, body: &str) {
        let skill_dir = root.join(name);
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {name} skill\n---\n\n{body}\n"),
        )
        .unwrap();
    }

    fn temp_agent(tag: &str) -> (PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!(
            "acowork-merged-skills-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let package_dir = base.join("package");
        let work_dir = package_dir.join("workspace");
        std::fs::create_dir_all(package_dir.join("skills")).unwrap();
        (package_dir, work_dir)
    }

    /// Acceptance ① — a same-name skill in the instance layer overrides the
    /// packaged one, and the override is reported as `origin: instance`.
    #[test]
    fn instance_layer_overrides_package_layer_and_reports_its_origin() {
        let (package_dir, work_dir) = temp_agent("override");
        write_skill(&package_dir.join("skills"), "weekly-report", "PACKAGED");
        write_skill(&work_dir.join("skills"), "weekly-report", "SELF-ITERATED");

        let merged = SkillLayers::new(&package_dir, &work_dir).load().unwrap();

        let (skill, origin) = merged.resolve("weekly-report").expect("skill resolves");
        assert_eq!(origin, SkillOrigin::Instance);
        assert!(
            skill.instructions.contains("SELF-ITERATED"),
            "instance layer must win on a name collision, got: {}",
            skill.instructions
        );
        assert_eq!(
            merged.entries().len(),
            1,
            "the collision must not duplicate the entry"
        );

        let _ = std::fs::remove_dir_all(&package_dir);
    }

    /// Acceptance ② — the two-level merge order: both layers are listed, each
    /// with its own origin, and the package copy of a collision stays on disk
    /// (an upgrade can still deliver it).
    #[test]
    fn merge_lists_both_layers_with_per_skill_origin() {
        let (package_dir, work_dir) = temp_agent("order");
        // Package-only, instance-only, and a collision.
        write_skill(&package_dir.join("skills"), "shipped-only", "PACKAGED");
        write_skill(&package_dir.join("skills"), "shared", "PACKAGED");
        write_skill(&work_dir.join("skills"), "self-only", "SELF-ITERATED");
        write_skill(&work_dir.join("skills"), "shared", "SELF-ITERATED");

        let merged = SkillLayers::new(&package_dir, &work_dir).load().unwrap();

        let listed: Vec<(&str, SkillOrigin)> = merged
            .entries()
            .into_iter()
            .map(|(skill, origin)| (skill.name.as_str(), origin))
            .collect();
        assert_eq!(
            listed,
            vec![
                ("self-only", SkillOrigin::Instance),
                ("shared", SkillOrigin::Instance),
                ("shipped-only", SkillOrigin::Package),
            ],
            "both layers must be listed, name-sorted, each with its own origin"
        );

        // The package copy is untouched — the override is a read-time
        // decision, not a write to the signed package.
        let packaged = std::fs::read_to_string(
            package_dir.join("skills").join("shared").join("SKILL.md"),
        )
        .unwrap();
        assert!(packaged.contains("PACKAGED"));

        let _ = std::fs::remove_dir_all(&package_dir);
    }

    /// Either layer may be absent (a freshly installed agent has no instance
    /// layer yet) — absent is empty, not an error, and not a failure.
    #[test]
    fn absent_layers_resolve_to_empty() {
        let (package_dir, work_dir) = temp_agent("absent");
        let layers = SkillLayers::new(&package_dir, &work_dir);
        let merged = layers.load().unwrap();
        assert!(merged.entries().is_empty());
        assert!(layers.load_or_default().build_skill_summary().is_empty());

        write_skill(&work_dir.join("skills"), "self-only", "SELF-ITERATED");
        let merged = layers.load().unwrap();
        let entries = merged.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].1, SkillOrigin::Instance);

        let _ = std::fs::remove_dir_all(&package_dir);
    }

    /// The detail view and the list view are one resolution: for every listed
    /// skill, `resolve` must report the same definition and the same layer.
    /// (Guards the symmetry that `get` + a separate origin lookup would lose.)
    #[test]
    fn resolve_and_entries_agree_for_every_skill() {
        let (package_dir, work_dir) = temp_agent("agree");
        write_skill(&package_dir.join("skills"), "a-shipped", "PACKAGED");
        write_skill(&package_dir.join("skills"), "b-both", "PACKAGED");
        write_skill(&work_dir.join("skills"), "b-both", "SELF-ITERATED");
        write_skill(&work_dir.join("skills"), "c-instance", "SELF-ITERATED");

        let merged = SkillLayers::new(&package_dir, &work_dir).load().unwrap();

        let listed = merged.entries();
        assert_eq!(listed.len(), 3);
        for (skill, origin) in listed {
            let (resolved, resolved_origin) = merged
                .resolve(&skill.name)
                .expect("every listed skill resolves");
            assert_eq!(resolved.name, skill.name);
            assert_eq!(
                resolved.version, skill.version,
                "list and detail must hand out the same definition for '{}'",
                skill.name
            );
            assert_eq!(
                resolved_origin, origin,
                "list and detail must report the same layer for '{}'",
                skill.name
            );
        }

        let _ = std::fs::remove_dir_all(&package_dir);
    }
}