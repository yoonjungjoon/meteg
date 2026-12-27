use meteg_core::{Contract, InvalidPlan, Issuer, Policy, Requirement, Task};

fn policy() -> Policy {
    Policy {
        id: "readonly-review".into(),
        version: 1,
        requirements: vec![Requirement {
            check_id: "verify".into(),
            issuer: Issuer::Runner,
            spec: "check contract".into(),
        }],
        read_paths: vec!["src".into(), "docs".into()],
        write_paths: vec!["src/api".into()],
    }
}

fn task(id: &str, parents: &[&str], output_pos: Option<u32>) -> Task {
    Task {
        id: id.into(),
        role: "research".into(),
        contract: Contract {
            goal: "find references".into(),
            inputs: vec![],
            read_paths: vec!["src/main.rs".into()],
            write_paths: vec![],
            output: "report".into(),
            done_when: "all references located".into(),
        },
        parents: parents.iter().map(|&s| s.into()).collect(),
        output_pos,
    }
}

#[test]
fn nonhuman_check_is_mandatory_and_each_requirement_is_distinct() {
    let mut policy = policy();
    assert_eq!(policy.validate(), Ok(()));
    policy.requirements[0].issuer = Issuer::Human;
    assert_eq!(policy.validate(), Err(InvalidPlan::Policy));
    policy.requirements.push(Requirement {
        check_id: "review".into(),
        issuer: Issuer::Reviewer,
        spec: "check source ranges".into(),
    });
    assert_eq!(policy.validate(), Ok(()));
    policy.requirements[1].check_id = "verify".into();
    assert_eq!(policy.validate(), Err(InvalidPlan::Policy));
    policy.requirements.clear();
    assert_eq!(policy.validate(), Err(InvalidPlan::Policy));
}

#[test]
fn graph_order_is_irrelevant_but_missing_duplicate_and_cyclic_edges_fail() {
    let p = policy();
    let mut tasks = [
        task("join", &["a", "b"], Some(1)),
        task("a", &["source"], None),
        task("b", &["source"], None),
        task("source", &[], None),
    ];
    assert_eq!(p.validate_graph(&tasks), Ok(()));
    tasks[3].parents = vec!["missing".into()];
    assert_eq!(p.validate_graph(&tasks), Err(InvalidPlan::Parent));
    tasks[3].parents = vec!["join".into()];
    assert_eq!(p.validate_graph(&tasks), Err(InvalidPlan::Cycle));
    tasks[3].parents.clear();
    tasks[0].parents = vec!["b".into(), "b".into()];
    assert_eq!(p.validate_graph(&tasks), Err(InvalidPlan::Parent));
}

#[test]
fn graph_must_produce_an_ordered_unambiguous_output() {
    let p = policy();
    let a = task("a", &[], Some(1));
    assert_eq!(p.validate_graph(&[]), Err(InvalidPlan::Task));
    assert_eq!(
        p.validate_graph(&[task("a", &[], None)]),
        Err(InvalidPlan::Task)
    );
    for b in [
        task("b", &[], Some(0)),
        task("b", &[], Some(1)),
        task("a", &[], Some(2)),
    ] {
        assert_eq!(p.validate_graph(&[a.clone(), b]), Err(InvalidPlan::Task));
    }
}

#[test]
fn read_permissions_never_grant_write_access_or_path_prefix_matches() {
    let p = policy();
    let mut t = task("a", &[], Some(1));
    t.contract.write_paths = vec!["src/api/command.rs".into()];
    assert_eq!(p.validate_graph(std::slice::from_ref(&t)), Ok(()));
    for invalid in [
        "src/api2",
        "src",
        "docs",
        "src/api/../secret",
        "src/api/.git/HEAD",
        "src/api//name",
        "src/api/.",
        "/src/api",
        "src/api/name\\file",
    ] {
        t.contract.write_paths = vec![invalid.into()];
        assert_eq!(
            p.validate_graph(std::slice::from_ref(&t)),
            Err(InvalidPlan::Scope),
            "{invalid}"
        );
    }
    t.contract.write_paths.clear();
    t.contract.read_paths = vec!["docs-other/file".into()];
    assert_eq!(p.validate_graph(&[t]), Err(InvalidPlan::Scope));
}
