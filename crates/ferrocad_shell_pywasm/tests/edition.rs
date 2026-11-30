//! A browser workbench: the Parametric app script over the sample document.

use ferrocad_python_host::PythonRuntime;
use ferrocad_shell_api::Surface;
use ferrocad_shell_api::app::ScriptHost;
use ferrocad_shell_pywasm::RustPythonRuntime;

/// The script the browser boots by default registers the Parametric creation commands,
/// exposes the datum hook (so the edition, not the document half, owns it), and reads
/// the same sample tree the document half does.
#[test]
fn the_parametric_script_registers_its_creation_commands() {
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            let runtime =
                RustPythonRuntime::new_as("ferrocad_parametric").expect("boot the edition");
            assert_eq!(runtime.entry(), "ferrocad_parametric");
            let commands = runtime
                .call(
                    "evaluate",
                    &["import FreeCADGui; print(sorted(FreeCADGui.listCommands()))"],
                )
                .expect("evaluate");
            for id in ["Part_Box", "Part_Cylinder", "Part_Sphere", "Part_Cone"] {
                assert!(commands.contains(id), "{id} is not registered: {commands}");
            }
            assert!(
                runtime.has_function("add_datum_plane"),
                "the edition owns the datum hook"
            );
            let tree = runtime.call("model_tree", &[]).expect("model_tree");
            assert!(tree.contains("Params"), "the sample tree: {tree}");
        })
        .expect("thread")
        .join()
        .expect("join");
}

#[test]
fn the_creation_commands_fill_the_solid_pill() {
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            let host = ferrocad_shell_pywasm::new_as("ferrocad_parametric").expect("host");
            let commands = host.commands();
            let command = commands
                .iter()
                .find(|command| command.id == "Part_Box")
                .expect("Part_Box");
            assert_eq!(command.surface(), Surface::Creation);
            assert_eq!(command.category, "Solid");
        })
        .expect("thread")
        .join()
        .expect("join");
}

#[test]
fn an_unknown_app_script_is_refused() {
    let error = match RustPythonRuntime::new_as("not_an_edition") {
        Ok(_) => panic!("an unknown app script was accepted"),
        Err(error) => error,
    };
    assert!(error.contains("unknown app script"), "{error}");
}
