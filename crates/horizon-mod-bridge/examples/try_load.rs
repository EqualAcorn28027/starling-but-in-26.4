//! Try loading Java jars and Bedrock packs together from two folders:
//! `cargo run -p horizon-mod-bridge --example try_load -- <horizon-mods> <bedrock-mods> [out]`

use horizon_mod_bridge::plan;
use std::path::PathBuf;

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let java = PathBuf::from(args.next().ok_or("usage: try_load <java_dir> <bedrock_dir> [out]")?);
    let bedrock = PathBuf::from(args.next().ok_or("usage: try_load <java_dir> <bedrock_dir> [out]")?);
    let out = args.next().map(PathBuf::from);
    let result = plan(&java, &bedrock);
    println!("Java + Bedrock load plan ({} mods)", result.entries.len());
    for e in &result.entries {
        println!(
            "[{:?}/{:?}] {} v{} ({}): {} data, {} code, ns={:?}",
            e.origin,
            e.ability,
            e.name,
            e.version,
            e.id,
            e.data_files,
            e.code_files,
            e.namespaces
        );
        for note in &e.notes {
            println!("    - {note}");
        }
    }
    for c in &result.conflicts {
        println!("CONFLICT {}: {:?}", c.namespace, c.files);
    }
    for (file, err) in &result.skipped {
        println!("SKIP {file}: {err}");
    }
    if let Some(out) = out {
        let report = horizon_mod_bridge::materialize(&java, &bedrock, &out)?;
        println!(
            "MATERIALIZED {} packs ({} files) into {}",
            report.mounted.len(),
            report.total_files,
            out.display()
        );
        print!("{}", horizon_mod_bridge::report_text(&report));
    }
    Ok(())
}
