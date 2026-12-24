//! Compiles the Core ML packages in one folder into another and copies the rest.
use std::path::Path;

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let [_, from, to] = args.as_slice() else { return Err("usage: compile_models FROM TO".into()) };
    let (from, to) = (Path::new(from), Path::new(to));
    std::fs::create_dir_all(to.join("coreml")).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(from.join("coreml")).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        let used = !name.ends_with("_15s") && !name.ends_with("_t600");
        if used && path.extension().is_some_and(|e| e == "mlpackage") {
            aloud::coreml::compile(&path, &to.join("coreml").join(name + ".mlmodelc"))?;
        }
    }
    for part in ["g2p", "runtime", "voices"] {
        let copied = std::process::Command::new("/bin/cp").arg("-R").arg(from.join(part)).arg(to).status();
        if !copied.is_ok_and(|s| s.success()) {
            return Err(format!("could not copy {part}"));
        }
    }
    Ok(())
}
