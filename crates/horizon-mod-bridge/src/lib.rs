//! Loading Java Edition mod jars and Bedrock Edition packs side by side, from the game's side
//! only: neither archive is rewritten. Every file is inspected, classified by what the Rust game
//! can actually use (data/assets vs. bytecode/scripts), and the usable files are extracted into a
//! plain view the existing pack loaders can read.
//!
//! This is the preparation layer for mod loading. Java jars with `.class` files or mixin configs,
//! and Bedrock packs with JavaScript scripts, are reported as [`Ability::NeedsRuntime`]: their
//! data and assets are still loadable, while their code cannot run without a JVM or JS runtime.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

/// Which edition's archive an entry came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Origin {
    Java,
    Bedrock,
}

/// What the game can do with an archive right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Ability {
    /// Only data/assets: the game's pack loaders can read it directly.
    DataAndAssets,
    /// Has bytecode or scripts: data/assets load, code needs a runtime.
    NeedsRuntime,
}

/// One inspected mod archive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModEntry {
    pub origin: Origin,
    /// File name on disk (`example.jar`, `pack.mcpack`).
    pub file: String,
    /// Java mod id or Bedrock pack uuid.
    pub id: String,
    pub name: String,
    pub version: String,
    pub ability: Ability,
    /// Data and asset files the game can read.
    pub data_files: usize,
    /// `.class`, mixin configs, or `.js` scripts that need a runtime.
    pub code_files: usize,
    /// Namespaces (`data/<ns>/`, `assets/<ns>/`) this mod contributes.
    pub namespaces: Vec<String>,
    /// Human-readable notes about what can and cannot be used yet.
    pub notes: Vec<String>,
}

/// Two mods contributing the same namespace; `LoadPlan.entries` order decides the winner.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conflict {
    pub namespace: String,
    pub files: Vec<String>,
}

/// A combined Java + Bedrock load plan.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadPlan {
    /// Java entries first, then Bedrock, so a Java pack wins a namespace tie.
    pub entries: Vec<ModEntry>,
    pub conflicts: Vec<Conflict>,
    /// Files that looked like mods but could not be read.
    pub skipped: Vec<(String, String)>,
}

/// Reject `..`, absolute paths and prefixes that could escape `dest`.
fn safe_relative(name: &str) -> Option<PathBuf> {
    let path = Path::new(name);
    if name.contains('\\') || path.is_absolute() {
        return None;
    }
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(s) => out.push(s),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

fn open_zip(path: &Path) -> Result<zip::ZipArchive<File>, String> {
    File::open(path)
        .map_err(|e| format!("{}: {e}", path.display()))
        .and_then(|f| zip::ZipArchive::new(f).map_err(|e| e.to_string()))
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Read a Java Edition mod jar's own metadata and classify its contents. Never modifies the jar.
pub fn inspect_java(path: &Path) -> Result<ModEntry, String> {
    let info = horizon_port_pack::jar::read(path)?;
    let mut zip = open_zip(path)?;
    let mut names = Vec::with_capacity(zip.len());
    for i in 0..zip.len() {
        let entry = zip.by_index(i).map_err(|e| e.to_string())?;
        if let Ok(name) = entry.name().map(|n| n.into_owned()) {
            names.push(name);
        }
    }
    let census = horizon_port_pack::jar::census(&names);
    let mut namespaces = BTreeSet::new();
    for name in &names {
        for prefix in ["data/", "assets/"] {
            if let Some(rest) = name.strip_prefix(prefix) {
                if let Some((ns, _)) = rest.split_once('/') {
                    if !ns.is_empty() && ns.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-' || c == '.') {
                        namespaces.insert(ns.to_owned());
                    }
                }
            }
        }
    }
    let code_files = census.classes + census.mixin_configs;
    let mut notes = Vec::new();
    if code_files > 0 {
        notes.push(format!(
            "{code_files} Java class/mixin entries need a JVM: only this jar's data and assets can load in Horizon"
        ));
    }
    if census.pack_mcmeta {
        notes.push("has pack.mcmeta: data/assets can be mounted as a pack".into());
    } else if census.data_files > 0 || census.item_models > 0 || census.textures > 0 {
        notes.push("no pack.mcmeta: data/assets need a generated pack wrapper to mount".into());
    }
    Ok(ModEntry {
        origin: Origin::Java,
        file: file_name(path),
        id: info.mod_id,
        name: if info.name.is_empty() { file_name(path) } else { info.name },
        version: info.version,
        ability: if code_files == 0 {
            Ability::DataAndAssets
        } else {
            Ability::NeedsRuntime
        },
        data_files: census.data_files.max(
            census.recipes
                + census.loot_tables
                + census.tags
                + census.worldgen
                + census.structures
                + census.languages
                + census.textures
                + census.sounds
                + census.blockstates
                + census.item_models,
        ),
        code_files,
        namespaces: namespaces.into_iter().collect(),
        notes,
    })
}

/// A Bedrock `manifest.json` module, reduced to the fields the bridge uses.
#[derive(Clone, Debug, Default)]
struct BedrockManifest {
    name: String,
    version: String,
    uuid: String,
    modules: Vec<String>,
}

fn json_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Object(map) => map
            .values()
            .find_map(|v| v.as_str())
            .unwrap_or_default()
            .to_owned(),
        serde_json::Value::Array(items) => items
            .iter()
            .filter_map(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join("."),
        serde_json::Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn read_manifest(bytes: &[u8]) -> Result<BedrockManifest, String> {
    let json: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| format!("manifest.json: {e}"))?;
    let header = &json["header"];
    let uuid = header["uuid"].as_str().unwrap_or_default().to_owned();
    if uuid.is_empty() || header.is_null() {
        return Err("manifest.json: no header.uuid (not a Bedrock pack)".into());
    }
    Ok(BedrockManifest {
        name: json_text(&header["name"]),
        version: json_text(&header["version"]),
        uuid,
        modules: json["modules"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|m| m["type"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default(),
    })
}

/// Read a `.mcpack` / `.mcaddon` (or extracted folder) and classify its contents. Never modifies it.
/// A `.mcaddon` is an archive of `.mcpack`s, so nested packs are expanded one level.
pub fn inspect_bedrock(path: &Path) -> Result<Vec<ModEntry>, String> {
    let stem = file_name(path);
    let files = read_bedrock_files(path)?;
    let found = bedrock_manifests(&files);
    if found.is_empty() {
        return Err(format!("{stem}: no Bedrock manifest.json inside"));
    }
    let mut entries = Vec::new();
    for (manifest_name, manifest) in found {
        let prefix = manifest_name
            .rsplit_once('/')
            .map(|(dir, _)| format!("{dir}/"))
            .unwrap_or_default();
        let local: Vec<&(String, Vec<u8>)> = files
            .iter()
            .filter(|(n, _)| n.starts_with(&prefix) && safe_relative(n).is_some())
            .collect();
        let code_files = local.iter().filter(|(n, _)| n.ends_with(".js")).count();
        let data_files = local
            .iter()
            .filter(|(n, _)| {
                n.ends_with(".json")
                    || n.ends_with(".mcfunction")
                    || n.ends_with(".lang")
                    || n.ends_with(".png")
                    || n.ends_with(".tga")
                    || n.ends_with(".ogg")
                    || n.ends_with(".wav")
            })
            .count();
        let mut notes = Vec::new();
        if !manifest.modules.is_empty() {
            notes.push(format!("modules: {}", manifest.modules.join(", ")));
        }
        if code_files > 0 {
            notes.push(format!(
                "{code_files} Bedrock script(.js) files need a JS runtime: only data/assets can load in Horizon"
            ));
        }
        if manifest.modules.iter().any(|m| m == "data") {
            notes.push("Bedrock behavior-pack JSON and .mcfunction syntax differs from Java data packs; conversion is needed before execution".into());
        }
        let label = if manifest.name.is_empty() {
            stem.clone()
        } else {
            manifest.name
        };
        entries.push(ModEntry {
            origin: Origin::Bedrock,
            file: if prefix.is_empty() {
                stem.clone()
            } else {
                format!("{stem}::{prefix}", prefix = prefix.trim_end_matches('/'))
            },
            id: manifest.uuid,
            name: label,
            version: manifest.version,
            ability: if code_files == 0 {
                Ability::DataAndAssets
            } else {
                Ability::NeedsRuntime
            },
            data_files,
            code_files,
            namespaces: Vec::new(),
            notes,
        });
    }
    Ok(entries)
}

/// All readable files of a Bedrock archive, with `.mcaddon` members expanded one level.
fn read_bedrock_files(path: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    if path.is_dir() {
        let mut names = Vec::new();
        collect_dir(path, path, &mut names)?;
        let mut out = Vec::with_capacity(names.len());
        for name in names {
            if safe_relative(&name).is_none() {
                continue;
            }
            let bytes = fs::read(path.join(&name)).map_err(|e| format!("{name}: {e}"))?;
            out.push((name, bytes));
        }
        return Ok(out);
    }
    let entries = read_zip_files(path)?;
    let mut out = Vec::with_capacity(entries.len());
    for (name, bytes) in entries {
        let lower = name.to_ascii_lowercase();
        let nested = lower.ends_with(".mcpack") || lower.ends_with(".mcaddon");
        if nested {
            if let Ok(mut inner) = zip::ZipArchive::new(std::io::Cursor::new(bytes.as_slice())) {
                for i in 0..inner.len() {
                    let Ok(mut e) = inner.by_index(i) else { continue };
                    if e.is_dir() {
                        continue;
                    }
                    let Ok(raw) = e.name().map(|n| n.into_owned()) else { continue };
                    if safe_relative(&raw).is_none() {
                        continue;
                    }
                    let mut buf = Vec::new();
                    if e.read_to_end(&mut buf).is_ok() {
                        out.push((format!("{name}/{raw}"), buf));
                    }
                }
                continue;
            }
        }
        out.push((name, bytes));
    }
    Ok(out)
}

/// All `manifest.json` files in a Bedrock file list, with their parsed header.
fn bedrock_manifests(files: &[(String, Vec<u8>)]) -> Vec<(String, BedrockManifest)> {
    let mut found = BTreeMap::new();
    for (name, bytes) in files {
        if name == "manifest.json" || name.ends_with("/manifest.json") {
            if let Ok(manifest) = read_manifest(bytes) {
                found.insert(name.clone(), manifest);
            }
        }
    }
    found.into_iter().collect()
}

fn collect_dir(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let rel = path
            .strip_prefix(root)
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .replace('\\', "/");
        if path.is_dir() {
            collect_dir(root, &path, out)?;
        } else {
            out.push(rel);
        }
    }
    Ok(())
}

/// Scan a Java mod folder (`horizon-mods/`) and a Bedrock pack folder (`bedrock-mods/`) together,
/// in that order, reporting namespace collisions.
pub fn plan(java_dir: &Path, bedrock_dir: &Path) -> LoadPlan {
    let mut out = LoadPlan::default();
    for (dir, origin) in [(java_dir, Origin::Java), (bedrock_dir, Origin::Bedrock)] {
        let Ok(rd) = fs::read_dir(dir) else { continue };
        let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            if !path.is_file() {
                continue;
            }
            let ext = path
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            let result = match origin {
                Origin::Java if ext == "jar" => inspect_java(&path).map(|e| vec![e]),
                Origin::Java if ext == "zip" => inspect_java_pack(&path).map(|e| vec![e]),
                Origin::Bedrock if matches!(ext.as_str(), "mcpack" | "mcaddon" | "zip") => {
                    inspect_bedrock(&path)
                }
                _ => continue,
            };
            match result {
                Ok(entries) => out.entries.extend(entries),
                Err(e) => out.skipped.push((file_name(&path), e)),
            }
        }
    }
    let mut by_ns: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for entry in &out.entries {
        for ns in &entry.namespaces {
            by_ns.entry(ns.clone()).or_default().push(entry.file.clone());
        }
    }
    out.conflicts = by_ns
        .into_iter()
        .filter(|(_, files)| files.len() > 1)
        .map(|(namespace, files)| Conflict { namespace, files })
        .collect();
    out
}

/// Copy only `pack.mcmeta`, `data/` and `assets/` out of a Java jar into `dest`, leaving the jar
/// untouched. The result is a plain pack directory the existing pack loaders can mount.
pub fn extract_java_pack(path: &Path, dest: &Path) -> Result<usize, String> {
    let mut zip = open_zip(path)?;
    let mut count = 0;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        if entry.is_dir() {
            continue;
        }
        let raw = entry.name().map_err(|e| e.to_string()).map(|n| n.into_owned()).map_err(|e| e.to_string())?;
        if !(raw == "pack.mcmeta" || raw.starts_with("data/") || raw.starts_with("assets/")) {
            continue;
        }
        let rel = safe_relative(&raw).ok_or_else(|| format!("unsafe entry {raw}"))?;
        let to = dest.join(rel);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let mut file = File::create(&to).map_err(|e| format!("{}: {e}", to.display()))?;
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf).map_err(|e| e.to_string())?;
        file.write_all(&buf).map_err(|e| format!("{}: {e}", to.display()))?;
        count += 1;
    }
    Ok(count)
}

/// Copy the usable data/asset files of a Bedrock pack into `dest`, leaving the archive untouched.
pub fn extract_bedrock_pack(path: &Path, dest: &Path) -> Result<usize, String> {
    let mut zip = open_zip(path)?;
    let mut count = 0;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        if entry.is_dir() {
            continue;
        }
        let raw = entry.name().map_err(|e| e.to_string()).map(|n| n.into_owned()).map_err(|e| e.to_string())?;
        let useful = raw.ends_with(".json")
            || raw.ends_with(".mcfunction")
            || raw.ends_with(".lang")
            || raw.ends_with(".png")
            || raw.ends_with(".tga")
            || raw.ends_with(".ogg")
            || raw.ends_with(".wav");
        if !useful {
            continue;
        }
        let rel = safe_relative(&raw).ok_or_else(|| format!("unsafe entry {raw}"))?;
        let to = dest.join(rel);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let mut file = File::create(&to).map_err(|e| format!("{}: {e}", to.display()))?;
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf).map_err(|e| e.to_string())?;
        file.write_all(&buf).map_err(|e| format!("{}: {e}", to.display()))?;
        count += 1;
    }
    Ok(count)
}

/// Minecraft 26.4 pack formats: data packs 129, resource packs 104.
pub const DATA_PACK_FORMAT: i32 = 129;
pub const ASSET_PACK_FORMAT: i32 = 104;

/// One standard Minecraft pack written out of a mod archive, ready for the game's pack loaders.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountedPack {
    /// Source archive name (`fabric-api-....jar`, `mclive2022.mcaddon`).
    pub source: String,
    /// Java mod id or Bedrock pack uuid.
    pub id: String,
    pub origin: Origin,
    pub ability: Ability,
    /// `java-data`, `java-assets`, `bedrock-data`, `bedrock-assets`, or `bedrock-view`.
    pub kind: String,
    /// Directory relative to the materialize output root.
    pub dir: String,
    /// Files written into this pack.
    pub files: usize,
    pub pack_format: Option<i32>,
}

/// The result of materializing every Java jar and Bedrock pack into standard packs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterializeReport {
    pub plan: LoadPlan,
    pub mounted: Vec<MountedPack>,
    pub total_files: usize,
    pub notes: Vec<String>,
}

fn read_zip_files(path: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut zip = open_zip(path)?;
    let mut out = Vec::with_capacity(zip.len());
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        if entry.is_dir() {
            continue;
        }
        let raw = entry
            .name()
            .map_err(|e| e.to_string())
            .map(|n| n.into_owned())
            .map_err(|e| e.to_string())?;
        if safe_relative(&raw).is_none() {
            continue;
        }
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf).map_err(|e| e.to_string())?;
        out.push((raw, buf));
    }
    Ok(out)
}

fn write_files(dest: &Path, files: &[(String, Vec<u8>)]) -> Result<usize, String> {
    let mut count = 0;
    for (rel, bytes) in files {
        let rel = safe_relative(rel).ok_or_else(|| format!("unsafe entry {rel}"))?;
        let to = dest.join(rel);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        fs::write(&to, bytes).map_err(|e| format!("{}: {e}", to.display()))?;
        count += 1;
    }
    Ok(count)
}

fn rel_posix(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn slug(raw: &str) -> String {
    let mut out: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    while out.starts_with('_') || out.starts_with('.') {
        out.remove(0);
    }
    if out.is_empty() {
        out.push_str("pack");
    }
    out.chars().take(64).collect()
}

/// Inspect a plain Java data/resource pack zip (no `fabric.mod.json`, has `pack.mcmeta`).
pub fn inspect_java_pack(path: &Path) -> Result<ModEntry, String> {
    let files = read_zip_files(path)?;
    let meta = files
        .iter()
        .find(|(n, _)| n == "pack.mcmeta")
        .map(|(_, b)| b.clone())
        .ok_or_else(|| format!("{}: no pack.mcmeta (not a Java data/resource pack)", file_name(path)))?;
    let mut namespaces = BTreeSet::new();
    let mut data_files = 0;
    for (name, _) in &files {
        for prefix in ["data/", "assets/"] {
            if let Some(rest) = name.strip_prefix(prefix) {
                if let Some((ns, _)) = rest.split_once('/') {
                    if !ns.is_empty()
                        && ns.chars().all(|c| {
                            c.is_ascii_lowercase()
                                || c.is_ascii_digit()
                                || c == '_'
                                || c == '-'
                                || c == '.'
                        })
                    {
                        namespaces.insert(ns.to_owned());
                        data_files += 1;
                    }
                }
            }
        }
    }
    let description = serde_json::from_slice::<serde_json::Value>(&meta)
        .ok()
        .map(|v| json_text(&v["pack"]["description"]))
        .unwrap_or_default();
    let stem = file_name(path)
        .trim_end_matches(".zip")
        .trim_end_matches(".jar")
        .to_owned();
    Ok(ModEntry {
        origin: Origin::Java,
        file: file_name(path),
        id: stem.clone(),
        name: if description.is_empty() { stem } else { description },
        version: String::new(),
        ability: Ability::DataAndAssets,
        data_files,
        code_files: 0,
        namespaces: namespaces.into_iter().collect(),
        notes: vec!["Java data/resource pack: data/assets mount directly".into()],
    })
}

/// Build a 26.4 `pack.mcmeta`, keeping the archive's own description and format when valid.
fn pack_mcmeta_bytes(original: &[(String, Vec<u8>)], format: i32, description: &str) -> Vec<u8> {
    if let Some((_, bytes)) = original.iter().find(|(n, _)| n == "pack.mcmeta") {
        if let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) {
            if value["pack"]["pack_format"].as_i64() == Some(i64::from(format)) {
                return bytes.clone();
            }
        }
    }
    let desc = if description.is_empty() {
        "Starling mod pack"
    } else {
        description
    };
    format!(
        "{{\"pack\":{{\"pack_format\":{format},\"description\":{}}}}}",
        serde_json::to_string(desc).unwrap_or_else(|_| "\"Starling mod pack\"".into())
    )
    .into_bytes()
}

/// Split a Java archive's `data/` and `assets/` into mountable packs with 26.4 pack formats.
/// Returns `(suffix, pack_format, files)` for each pack to write.
fn java_packs_from(
    files: &[(String, Vec<u8>)],
) -> Vec<(String, i32, Vec<(String, Vec<u8>)>)> {
    let mut unique: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for (name, bytes) in files {
        if name.starts_with("data/") || name.starts_with("assets/") {
            unique.insert(name.clone(), bytes.clone());
        }
    }
    let has_data = unique.keys().any(|n| n.starts_with("data/"));
    let has_assets = unique.keys().any(|n| n.starts_with("assets/"));
    let mut out = Vec::new();
    if has_data {
        let subset: Vec<_> = unique
            .iter()
            .filter(|(n, _)| n.starts_with("data/"))
            .map(|(n, b)| (n.clone(), b.clone()))
            .collect();
        let suffix = if has_assets { "-data" } else { "" };
        out.push((suffix.to_owned(), DATA_PACK_FORMAT, subset));
    }
    if has_assets {
        let subset: Vec<_> = unique
            .iter()
            .filter(|(n, _)| n.starts_with("assets/"))
            .map(|(n, b)| (n.clone(), b.clone()))
            .collect();
        let suffix = if has_data { "-assets" } else { "" };
        out.push((suffix.to_owned(), ASSET_PACK_FORMAT, subset));
    }
    out
}

fn bedrock_namespace(label: &str, uuid: &str) -> String {
    let mut ns: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    while ns.starts_with('_') || ns.starts_with('-') || ns.starts_with('.') {
        ns.remove(0);
    }
    while ns.ends_with('_') || ns.ends_with('-') || ns.ends_with('.') {
        ns.pop();
    }
    let short: String = uuid
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    if ns.len() < 2 {
        ns = format!("b_{}", short);
    }
    if ns.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        ns.insert_str(0, "b_");
    }
    ns.chars().take(64).collect()
}

/// Map a Bedrock pack-relative file into a Java data/asset path where the syntax is compatible.
/// Bedrock-only JSON (recipes, loot tables, entity definitions) is kept in `bedrock-view/`.
fn map_bedrock_file(name: &str, ns: &str) -> Option<(String, &'static str)> {
    let (rest, target) = if let Some(r) = name.strip_prefix("functions/") {
        (r, format!("data/{ns}/functions/{r}"))
    } else if let Some(r) = name.strip_prefix("function/") {
        (r, format!("data/{ns}/functions/{r}"))
    } else if let Some(r) = name.strip_prefix("textures/") {
        (r, format!("assets/{ns}/textures/{r}"))
    } else if let Some(r) = name.strip_prefix("sounds/") {
        (r, format!("assets/{ns}/sounds/{r}"))
    } else if name == "sound_definitions.json" {
        ("", format!("assets/{ns}/sounds/sound_definitions.json"))
    } else if let Some(r) = name.strip_prefix("texts/") {
        (r, format!("assets/{ns}/lang/{r}"))
    } else {
        return None;
    };
    if rest.contains("..") || target.contains("..") {
        return None;
    }
    let kind = if target.starts_with("data/") {
        "data"
    } else {
        "assets"
    };
    Some((target, kind))
}

/// Materialize every Java jar / data pack zip and Bedrock `.mcpack` / `.mcaddon` in the two source
/// folders as standard 26.4 packs under `out_dir`, plus `load-report.json` and `load-report.txt`.
/// Source archives are only read, never modified. Calling this again replaces only `out_dir`.
pub fn materialize(
    java_dir: &Path,
    bedrock_dir: &Path,
    out_dir: &Path,
) -> Result<MaterializeReport, String> {
    let _ = fs::remove_dir_all(out_dir);
    fs::create_dir_all(out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    let plan = plan(java_dir, bedrock_dir);
    let mut report = MaterializeReport {
        plan,
        ..Default::default()
    };

    // Java jars and plain data/resource pack zips.
    if let Ok(rd) = fs::read_dir(java_dir) {
        let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            if !path.is_file() {
                continue;
            }
            let ext = path
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if !matches!(ext.as_str(), "jar" | "zip") {
                continue;
            }
            let name = file_name(&path);
            let files = match read_zip_files(&path) {
                Ok(f) => f,
                Err(e) => {
                    report.notes.push(format!("{name}: unreadable: {e}"));
                    continue;
                }
            };
            let entry = report
                .plan
                .entries
                .iter()
                .find(|e| e.origin == Origin::Java && e.file == name);
            let (id, ability, description) = match entry {
                Some(e) => (e.id.clone(), e.ability, e.name.clone()),
                None => (
                    name.trim_end_matches(&format!(".{ext}")).to_owned(),
                    Ability::DataAndAssets,
                    String::new(),
                ),
            };
            let packs = java_packs_from(&files);
            if packs.is_empty() {
                report.notes.push(format!(
                    "{name}: no data/ or assets/ to mount ({:?})",
                    ability
                ));
                continue;
            }
            let base = slug(&id);
            for (suffix, format, mut subset) in packs {
                subset.push((
                    "pack.mcmeta".into(),
                    pack_mcmeta_bytes(&files, format, &description),
                ));
                let dir = out_dir.join("java").join(format!("{base}{suffix}"));
                let count = write_files(&dir, &subset)?;
                report.mounted.push(MountedPack {
                    source: name.clone(),
                    id: id.clone(),
                    origin: Origin::Java,
                    ability,
                    kind: if format == DATA_PACK_FORMAT {
                        "java-data"
                    } else {
                        "java-assets"
                    }
                    .into(),
                    dir: rel_posix(&dir, out_dir),
                    files: count,
                    pack_format: Some(format),
                });
                report.total_files += count;
            }
        }
    }

    // Bedrock behavior/resource packs and addon bundles.
    if let Ok(rd) = fs::read_dir(bedrock_dir) {
        let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            if !path.is_file() {
                continue;
            }
            let ext = path
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if !matches!(ext.as_str(), "mcpack" | "mcaddon" | "zip") {
                continue;
            }
            let name = file_name(&path);
            let files = match read_bedrock_files(&path) {
                Ok(f) => f,
                Err(e) => {
                    report.notes.push(format!("{name}: unreadable: {e}"));
                    continue;
                }
            };
            let ability = report
                .plan
                .entries
                .iter()
                .filter(|e| e.origin == Origin::Bedrock && e.file.starts_with(&name))
                .fold(Ability::DataAndAssets, |acc, e| {
                    if acc == Ability::NeedsRuntime || e.ability == Ability::NeedsRuntime {
                        Ability::NeedsRuntime
                    } else {
                        Ability::DataAndAssets
                    }
                });
            for (manifest_name, manifest) in bedrock_manifests(&files) {
                let prefix = manifest_name
                    .rsplit_once('/')
                    .map(|(dir, _)| format!("{dir}/"))
                    .unwrap_or_default();
                let local: Vec<(String, Vec<u8>)> = files
                    .iter()
                    .filter(|(n, _)| n.starts_with(&prefix))
                    .map(|(n, b)| (n[prefix.len()..].to_owned(), b.clone()))
                    .collect();
                let ns = bedrock_namespace(&manifest.name, &manifest.uuid);
                let short: String = manifest
                    .uuid
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .take(8)
                    .collect();
                let base = format!("{}-{}", slug(&manifest.name), short);
                let mut data_files: Vec<(String, Vec<u8>)> = Vec::new();
                let mut asset_files: Vec<(String, Vec<u8>)> = Vec::new();
                let mut view_files: Vec<(String, Vec<u8>)> = Vec::new();
                let mut mapped_data = 0usize;
                let mut mapped_assets = 0usize;
                if let Some((_, bytes)) = files.iter().find(|(n, _)| *n == manifest_name) {
                    view_files.push(("manifest.json".into(), bytes.clone()));
                }
                for (rel, bytes) in &local {
                    match map_bedrock_file(rel, &ns) {
                        Some((target, "data")) => {
                            mapped_data += 1;
                            data_files.push((target, bytes.clone()));
                        }
                        Some((target, _)) => {
                            mapped_assets += 1;
                            asset_files.push((target, bytes.clone()));
                        }
                        None => {
                            if (rel.ends_with(".json") || rel == "pack_icon.png")
                                && view_files.len() < 512
                            {
                                view_files.push((rel.clone(), bytes.clone()));
                            }
                        }
                    }
                }
                let view_dir = out_dir.join("bedrock-view").join(&base);
                let view_count = write_files(&view_dir, &view_files)?;
                report.mounted.push(MountedPack {
                    source: name.clone(),
                    id: manifest.uuid.clone(),
                    origin: Origin::Bedrock,
                    ability,
                    kind: "bedrock-view".into(),
                    dir: rel_posix(&view_dir, out_dir),
                    files: view_count,
                    pack_format: None,
                });
                report.total_files += view_count;
                for (kind, format, subset) in [
                    ("bedrock-data", DATA_PACK_FORMAT, data_files),
                    ("bedrock-assets", ASSET_PACK_FORMAT, asset_files),
                ] {
                    if subset.is_empty() {
                        continue;
                    }
                    let description = if manifest.name.is_empty() {
                        base.clone()
                    } else {
                        manifest.name.clone()
                    };
                    let mut to_write = subset;
                    to_write.push((
                        "pack.mcmeta".into(),
                        pack_mcmeta_bytes(&files, format, &description),
                    ));
                    let dir = out_dir.join("bedrock").join(&base);
                    let count = write_files(&dir, &to_write)?;
                    report.mounted.push(MountedPack {
                        source: name.clone(),
                        id: manifest.uuid.clone(),
                        origin: Origin::Bedrock,
                        ability,
                        kind: kind.into(),
                        dir: rel_posix(&dir, out_dir),
                        files: count,
                        pack_format: Some(format),
                    });
                    report.total_files += count;
                }
                report.notes.push(format!(
                    "{name}::{base}: Bedrock '{ns}' mapped {mapped_data} data, {mapped_assets} assets; Bedrock-only JSON kept in bedrock-view/{base}"
                ));
            }
        }
    }

    let json = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    fs::write(out_dir.join("load-report.json"), json)
        .map_err(|e| format!("load-report.json: {e}"))?;
    fs::write(out_dir.join("load-report.txt"), report_text(&report))
        .map_err(|e| format!("load-report.txt: {e}"))?;
    Ok(report)
}

/// Human-readable summary of a materialize run.
pub fn report_text(report: &MaterializeReport) -> String {
    let mut out = String::from("Starling mod load report (Java + Bedrock)\n");
    out.push_str(&format!(
        "Archives inspected: {} ({} mounted packs, {} files written)\n",
        report.plan.entries.len(),
        report.mounted.len(),
        report.total_files
    ));
    for e in &report.plan.entries {
        out.push_str(&format!(
            "[{:?}/{:?}] {} v{} ({}) — {} data, {} code, ns={:?}\n",
            e.origin, e.ability, e.name, e.version, e.file, e.data_files, e.code_files, e.namespaces
        ));
        for note in &e.notes {
            out.push_str(&format!("    - {note}\n"));
        }
    }
    for m in &report.mounted {
        out.push_str(&format!(
            "MOUNT {:<14} {:<16} {} ({} files, format {:?})\n",
            m.kind,
            format!("{:?}", m.origin),
            m.dir,
            m.files,
            m.pack_format
        ));
    }
    for c in &report.plan.conflicts {
        out.push_str(&format!("CONFLICT {}: {:?}\n", c.namespace, c.files));
    }
    for (file, err) in &report.plan.skipped {
        out.push_str(&format!("SKIP {file}: {err}\n"));
    }
    for note in &report.notes {
        out.push_str(&format!("NOTE {note}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use zip::write::SimpleFileOptions;

    fn archive(path: &Path, files: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
        for (name, bytes) in files {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "horizon-mod-bridge-{}-{}",
            name,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn java_and_bedrock_mods_load_in_one_plan() {
        let dir = temp("both");
        let java_dir = dir.join("horizon-mods");
        let bedrock_dir = dir.join("bedrock-mods");
        fs::create_dir_all(&java_dir).unwrap();
        fs::create_dir_all(&bedrock_dir).unwrap();
        archive(
            &java_dir.join("demo-fabric.jar"),
            &[
                ("fabric.mod.json", br#"{"id":"demo","version":"1.0"}"#),
                ("pack.mcmeta", br#"{"pack":{"pack_format":129}}"#),
                ("data/demo/recipes/cake.json", b"{}"),
                ("assets/demo/textures/x.png", b"png"),
                ("demo/Main.class", b"class"),
            ],
        );
        archive(
            &bedrock_dir.join("demo-behavior.mcpack"),
            &[
                (
                    "manifest.json",
                    br#"{"header":{"name":"Demo Behavior","version":[1,0,0],"uuid":"1111"},"modules":[{"type":"data"}]}"#,
                ),
                ("recipes/cake.json", b"{}"),
                ("functions/tick.mcfunction", b"say hi"),
            ],
        );
        let result = plan(&java_dir, &bedrock_dir);
        assert_eq!(result.entries.len(), 2);
        assert_eq!(result.entries[0].origin, Origin::Java);
        assert_eq!(result.entries[0].id, "demo");
        assert_eq!(result.entries[0].ability, Ability::NeedsRuntime);
        assert_eq!(result.entries[0].namespaces, ["demo"]);
        assert_eq!(result.entries[1].origin, Origin::Bedrock);
        assert_eq!(result.entries[1].id, "1111");
        assert_eq!(result.entries[1].name, "Demo Behavior");
        assert_eq!(result.entries[1].ability, Ability::DataAndAssets);
        assert!(result.skipped.is_empty());

        let extracted = dir.join("view");
        assert_eq!(extract_java_pack(&java_dir.join("demo-fabric.jar"), &extracted).unwrap(), 3);
        assert!(extracted.join("data/demo/recipes/cake.json").exists());
        assert!(!extracted.join("demo/Main.class").exists());
        let extracted_b = dir.join("bedrock-view");
        assert_eq!(
            extract_bedrock_pack(&bedrock_dir.join("demo-behavior.mcpack"), &extracted_b).unwrap(),
            3
        );
        assert!(extracted_b.join("functions/tick.mcfunction").exists());
    }

    #[test]
    fn conflicting_namespaces_are_reported() {
        let dir = temp("conflict");
        let java_dir = dir.join("j");
        let bedrock_dir = dir.join("b");
        fs::create_dir_all(&java_dir).unwrap();
        fs::create_dir_all(&bedrock_dir).unwrap();
        archive(
            &java_dir.join("a.jar"),
            &[
                ("fabric.mod.json", br#"{"id":"a","version":"1"}"#),
                ("data/shared/x.json", b"{}"),
            ],
        );
        archive(
            &java_dir.join("b.jar"),
            &[
                ("fabric.mod.json", br#"{"id":"b","version":"1"}"#),
                ("assets/shared/y.png", b"png"),
            ],
        );
        let result = plan(&java_dir, &bedrock_dir);
        assert_eq!(result.conflicts.len(), 1);
        assert_eq!(result.conflicts[0].namespace, "shared");
        assert_eq!(result.conflicts[0].files, ["a.jar", "b.jar"]);
    }

    #[test]
    fn unsafe_entries_are_rejected() {
        assert_eq!(safe_relative("data/a.json").unwrap(), PathBuf::from("data/a.json"));
        assert_eq!(safe_relative("../evil"), None);
        assert_eq!(safe_relative("/etc/passwd"), None);
        assert_eq!(safe_relative("a\\b"), None);
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("escape.txt", SimpleFileOptions::default()).unwrap();
        assert!(zip.finish().is_ok());
    }

    fn zip_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in files {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn materialize_mounts_java_jars_datapacks_and_nested_bedrock_addons() {
        let dir = temp("materialize");
        let java_dir = dir.join("horizon-mods");
        let bedrock_dir = dir.join("bedrock-mods");
        let out = dir.join("mounted-packs");
        fs::create_dir_all(&java_dir).unwrap();
        fs::create_dir_all(&bedrock_dir).unwrap();

        // A Java mod jar with data and assets but no pack.mcmeta.
        archive(
            &java_dir.join("example.jar"),
            &[
                ("fabric.mod.json", br#"{"id":"example","version":"1.0"}"#),
                ("data/example/recipes/cake.json", b"{}"),
                ("assets/example/textures/a.png", b"png"),
                ("example/Main.class", b"class"),
            ],
        );
        // A plain 26.4 data pack zip, like Terralith.
        archive(
            &java_dir.join("terralith.zip"),
            &[
                ("pack.mcmeta", br#"{"pack":{"pack_format":129,"description":"Terralith"}}"#),
                ("data/terralith/worldgen/biome/x.json", b"{}"),
            ],
        );
        // A .mcaddon containing two nested .mcpacks (the real Bedrock bundle layout).
        let bp = zip_bytes(&[
            (
                "manifest.json",
                br#"{"header":{"name":"Cool Addon","version":[1,0,0],"uuid":"abcd1234-0000"},"modules":[{"type":"data"}]}"#,
            ),
            ("functions/tick.mcfunction", b"say hi"),
            ("recipes/cake.json", b"{}"),
        ]);
        let rp = zip_bytes(&[
            (
                "manifest.json",
                br#"{"header":{"name":"Cool Addon","version":[1,0,0],"uuid":"abcd1234-0000"},"modules":[{"type":"resources"}]}"#,
            ),
            ("textures/blocks/stone.png", b"png"),
        ]);
        archive(
            &bedrock_dir.join("cool.mcaddon"),
            &[("BP.mcpack", &bp), ("RP.mcpack", &rp)],
        );

        let report = materialize(&java_dir, &bedrock_dir, &out).unwrap();
        assert_eq!(report.plan.entries.len(), 4, "{:?}", report.plan.skipped);
        assert!(report
            .mounted
            .iter()
            .any(|m| m.source == "example.jar" && m.kind == "java-data" && m.files == 2));
        assert!(report
            .mounted
            .iter()
            .any(|m| m.source == "example.jar" && m.kind == "java-assets" && m.files == 2));
        let terralith = out.join("java/terralith/pack.mcmeta");
        assert!(terralith.exists());
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&fs::read(&terralith).unwrap()).unwrap()
                ["pack"]["pack_format"],
            129
        );
        assert!(out.join("java/terralith/data/terralith/worldgen/biome/x.json").exists());
        assert!(report.mounted.iter().any(|m| m.kind == "bedrock-data"
            && m.dir.starts_with("bedrock/")
            && fs::read_to_string(out.join(&m.dir).join("data/cool_addon/functions/tick.mcfunction"))
                .unwrap()
                == "say hi"));
        assert!(report.mounted.iter().any(|m| m.kind == "bedrock-assets"
            && out.join(&m.dir).join("assets/cool_addon/textures/blocks/stone.png").exists()));
        assert!(out.join("load-report.json").exists());
        assert!(out.join("load-report.txt").exists());
        assert!(report_text(&report).contains("MOUNT"));
    }

    #[test]
    fn bedrock_namespace_sanitizes_names() {
        assert_eq!(bedrock_namespace("Cool Addon!", "abcd1234"), "cool_addon");
        assert_eq!(bedrock_namespace("123", "abcd1234"), "b_123");
        assert_eq!(bedrock_namespace("!!!", "abcd1234"), "b_abcd1234");
    }
}
