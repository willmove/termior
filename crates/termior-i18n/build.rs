//! Embed one ordered key set and parallel value lists. No JSON parsing
//! or per-key string allocations on application startup.
use std::{collections::BTreeMap, env, fs, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=locales");
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("missing OUT_DIR")?);
    let mut keys = None;
    for entry in fs::read_dir("locales")? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let table: BTreeMap<String, String> = serde_json::from_slice(&fs::read(&path)?)?;
        let mut names = String::new();
        let mut values = String::new();
        for (key, value) in table {
            if key.contains('\0') || value.contains('\0') || value.trim().is_empty() {
                return Err(format!("invalid translation in {} for {key}", path.display()).into());
            }
            names.push_str(&key);
            names.push('\0');
            values.push_str(&value);
            values.push('\0');
        }
        if keys.get_or_insert_with(|| names.clone()) != &names {
            return Err(format!("inconsistent translation keys in {}", path.display()).into());
        }
        fs::write(out.join(entry.file_name()).with_extension("values"), values)?;
    }
    fs::write(out.join("keys"), keys.ok_or("missing locales")?)?;
    Ok(())
}
