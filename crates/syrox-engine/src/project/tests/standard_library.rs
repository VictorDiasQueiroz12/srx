use super::*;

#[test]
fn standard_list_helpers_compose_project_defined_types() {
    let project = TempProject::new();
    project.write(
        "main.srx",
        r"
        value Number(int);
        struct Wrapped<T> { item: T; }
        fn wrap<T>(item: T) -> Wrapped<T> { Wrapped<T> { item = item; } }
        outputs {
            transformed: [Wrapped<Number>] = std::map<Number, Wrapped<Number>>(
                std::flatten<Number>([[Number(1)], [Number(2)]]), wrap<Number>
            );
        }
    ",
    );
    let configuration = package_configuration();
    lock_project_with(&project.0, &configuration).unwrap();
    let plan = value_projection_plan(&project.0, &configuration).unwrap();
    assert!(plan.to_string().contains("transformed"));
}

#[test]
fn imported_filter_map_keeps_affine_payloads_and_plan_enum_arguments() {
    let workspace = TempProject::new();
    let child = workspace.0.join("child");
    let consumer = workspace.0.join("consumer");
    fs::create_dir(&child).unwrap();
    fs::create_dir(&consumer).unwrap();
    fs::write(
        child.join("main.srx"),
        r"
        pub resource Ticket(int);
        pub enum Entry { Keep(Ticket), Drop }
        pub fn keep(entry: Entry) -> std::Option<Entry> {
            match entry {
                Keep(ticket) => std::Option::Some(Entry::Keep(ticket)),
                Drop => std::Option::None(),
            }
        }
        pub fn select(entry: Entry) -> std::Option<Ticket> {
            match entry {
                Keep(ticket) => std::Option::Some(ticket),
                Drop => std::Option::None(),
            }
        }
    ",
    )
    .unwrap();
    fs::write(consumer.join("main.srx"), r#"
        inputs { child = "path:../child"; }
        value Label(str);
        outputs {
            selected: [child::Ticket] = std::filter_map(
                std::filter(
                    [child::Entry::Keep(child::Ticket(1)), child::Entry::Drop, child::Entry::Keep(child::Ticket(2))],
                    child::keep
                ),
                child::select
            );
            status: std::Result<Label, Label> = std::Result::Ok(Label("done"));
        }
    "#).unwrap();
    let configuration = package_configuration();
    lock_project_with(&child, &configuration).unwrap();
    lock_project_with(&consumer, &configuration).unwrap();
    let plan = value_projection_plan(&consumer, &configuration).unwrap();
    let selected = plan
        .roots()
        .find(|root| root.name() == "selected")
        .unwrap();
    assert_eq!(selected.claims().count(), 2);
    let crate::plan::PlanValue::List {
        items,
        ..
    } = selected.value()
    else {
        panic!("expected selected list");
    };
    assert_eq!(items.len(), 2);
    let status = plan
        .roots()
        .find(|root| root.name() == "status")
        .unwrap();
    assert!(
        matches!(status.value(), crate::plan::PlanValue::Variant { index: 0, payload, .. } if payload.len() == 1)
    );
    assert!(plan.to_string().contains("done"));
}

#[test]
fn standard_library_rejects_an_empty_snapshot() {
    let source =
        AuthenticatedStandardSource::from_authenticated("std.srx", "value Std(str);").unwrap();
    assert!(AuthenticatedStandardLibrary::from_authenticated(vec![source]).is_ok());
    assert_eq!(
        AuthenticatedStandardLibrary::from_authenticated(vec![]).unwrap_err(),
        StandardLibraryError::InvalidSourceCount
    );
}

#[test]
fn plan_carries_authenticated_standard_library_provenance() {
    let project = TempProject::new();
    project.write(
        "main.srx",
        "value Number(int); outputs { answer: Number = 42; }",
    );
    let source =
        AuthenticatedStandardSource::from_authenticated("std.srx", "value Std(str);").unwrap();
    let library = AuthenticatedStandardLibrary::from_authenticated(vec![source]).unwrap();
    let configuration = CheckConfiguration {
        standard_library: Some(library.clone()),
        ..CheckConfiguration::default()
    };

    lock_project_with(&project.0, &configuration).unwrap();
    let plan = value_projection_plan(&project.0, &configuration).unwrap();
    let standard = plan.standard_library().unwrap();
    assert_eq!(standard.digest(), library.digest());
    assert!(plan.to_string().contains("std sha256 "));
}

const RELEASE_CONFIGURATION_SOURCE: &str =
    include_str!("../../../../../examples/configuration/main.srx");
const RELEASE_CONFIGURATION_LOCK: &str =
    include_str!("../../../../../examples/configuration/Syrox.lock");
const RELEASE_STANDARD_PIN: &str =
    "std present 14 e591f7e1efc3b75c3934fd9d62310057b51dd32edf5d97fb8ae8d3d94290b269";

#[test]
fn v0_1_0_pinned_shell_prepares_without_relocking() {
    let plan = prepare_release_shell(
        RELEASE_CONFIGURATION_SOURCE,
        RELEASE_CONFIGURATION_LOCK,
    );
    let service = &plan.consumers().next().unwrap().services()[0];
    assert_eq!(service.id(), "editor");
    assert!(service.secrets().is_empty());
    assert_eq!(service.files()[0].path(), "settings.ini");
    assert_eq!(
        service.files()[0].text(),
        "[editor]\nindent = 4\n"
    );
}

#[test]
fn v0_1_0_pinned_shell_preserves_secret_file_commands_without_relocking() {
    let source = r#"mod factories { mod tools {
    pub fn recipe() -> std::Recipe {
        std::Recipe {
            package = std::Package { id = "tools"; dependencies = []; };
            acquisition = std::Option::Some(std::Acquisition { sources = [std::source_request(
                "https://fixture.invalid/data",
                "0000000000000000000000000000000000000000000000000000000000000000", 4096
            )]; });
            build = std::Option::Some(std::Build {
                profile = std::BuildProfile::HostBootstrap; source_directory = "fixture";
                timeout_seconds = 1; source_format = std::BuildSourceFormat::Raw;
                steps = [std::BuildStep::Copy(std::BuildPath::Source, std::BuildPath::Output("out", "bin/run"))];
            });
            commands = [std::Command { name = "run"; output = "out"; path = "bin/run"; }];
        }
    }
} }
pub publish(factories, recipe): std::Recipe;
outputs {
    shell: std::Shell = std::Shell {
        pkgs = [];
        services = [std::Service {
            id = "web"; secrets = ["token"];
            commands = [std::ServiceCommand {
                name = "run"; command = std::recipe_command(tools, "run");
                arguments = [std::CommandArgument::SecretFile("token")];
            }];
        }];
    };
}
"#;
    // V0.1.0 project and main pins for the fixture above. Use the release
    // example's exact std pins, since both projects have no inputs or assets.
    let header = "syrox-lock
hash sha256
project 3c69fcac5b094907989936cbec675f499d14796d105265982c9e354610404dc0
main 1298 6cba2e50de24029346cfe76816521fd3869f5b471506b99b56b95c15b39c397e
inputs 0
";
    let (_, standard_and_footer) = RELEASE_CONFIGURATION_LOCK
        .split_once("\nstd present ")
        .unwrap();
    let lock = format!("{header}std present {standard_and_footer}");

    let plan = prepare_release_shell(source, &lock);
    let service = &plan.consumers().next().unwrap().services()[0];
    assert_eq!(service.id(), "web");
    assert_eq!(service.secrets(), ["token"]);
    assert_eq!(
        service.commands()[0].arguments(),
        &[crate::plan::PlanCommandArgument::SecretFile("token".into())]
    );
}

fn prepare_release_shell(source: &str, lock: &str) -> crate::plan::Plan {
    assert!(
        lock.lines()
            .any(|line| line == RELEASE_STANDARD_PIN)
    );
    let project = TempProject::new();
    project.write("main.srx", source);
    project.write("Syrox.lock", lock);
    let configuration = package_configuration();

    check_project_lock_with(&project.0, &configuration).unwrap();
    let plan = plan_project_consumer_with(&project.0, &configuration, "shell").unwrap();

    assert_eq!(plan.consumers().len(), 1);
    assert_eq!(
        plan.consumers().next().unwrap().kind(),
        crate::plan::PlanConsumerKind::Shell
    );
    assert_eq!(
        fs::read_to_string(project.0.join("main.srx")).unwrap(),
        source
    );
    assert_eq!(
        fs::read_to_string(project.0.join("Syrox.lock")).unwrap(),
        lock
    );
    assert_eq!(fs::read_dir(&project.0).unwrap().count(), 2);
    plan
}
