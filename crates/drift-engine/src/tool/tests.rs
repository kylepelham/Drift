use super::*;
use crate::llm::catalog::ToolProfile;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub(crate) struct Sandbox {
    pub ctx: Context,
}

impl Sandbox {
    pub(crate) fn new(name: &str) -> Self {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let root = crate::platform::temp::test_run().join(format!("drift-tool-{name}-{}", crate::random_hex(4)));
        let workspace = root.join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let workspace = canonical(&workspace);
        let engine = crate::Engine::open_with(
            &root.join("data"),
            crate::Options {
                file_credentials: true,
                ..Default::default()
            },
        )
        .unwrap();

        Self {
            ctx: Context {
                agent: "build".into(),
                config: Arc::new(engine.workspace_config(&workspace)),
                progress: Default::default(),
                command_model: None,
                by_command: false,
                workdir: None,
                workspace,
                session_id: "ses_test".into(),
                message_id: "msg_test".into(),
                call_id: "call_test".into(),
                files: Arc::new(SessionFiles::default()),
                abort: CancellationToken::new(),
                engine,
            },
        }
    }

    pub(crate) fn ctx_clone(&self) -> Context {
        Context {
            agent: self.ctx.agent.clone(),
            workspace: self.ctx.workspace.clone(),
            session_id: self.ctx.session_id.clone(),
            message_id: self.ctx.message_id.clone(),
            call_id: self.ctx.call_id.clone(),
            files: self.ctx.files.clone(),
            abort: self.ctx.abort.clone(),
            engine: self.ctx.engine.clone(),
            config: self.ctx.config.clone(),
            progress: self.ctx.progress.clone(),
            command_model: self.ctx.command_model.clone(),
            by_command: self.ctx.by_command,
            workdir: self.ctx.workdir.clone(),
        }
    }

    pub(crate) fn file(&self, path: &str, content: &str) -> PathBuf {
        let full = self.ctx.workspace.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(&full, content).unwrap();

        full
    }

    /// The configuration as a turn admitted now would see it.
    pub(crate) fn reload_config(&mut self) {
        self.ctx.config = Arc::new(self.ctx.engine.workspace_config(&self.ctx.workspace));
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.ctx.workspace.parent().unwrap());
    }
}

#[test]
fn registry_exposes_every_builtin_with_a_schema() {
    let registry = Registry::builtin();
    let names: Vec<String> = registry
        .specs(ToolProfile::Edit)
        .into_iter()
        .map(|spec| spec.name)
        .collect();
    assert_eq!(
        names,
        [
            "read",
            "write",
            "edit",
            "bash",
            "process",
            "browser",
            "save_image",
            "generate_image",
            "glob",
            "grep",
            "webfetch",
            "websearch",
            "todowrite",
            "question",
            "skill",
            "report_findings",
            "task",
            "task_output",
            "task_message",
            "task_stop",
            "read_thread",
            "worktree_create",
            "worktree_list",
            "worktree_remove",
            "session_move"
        ]
    );
    let patching: Vec<String> = registry
        .specs(ToolProfile::ApplyPatch)
        .into_iter()
        .map(|spec| spec.name)
        .collect();
    assert_eq!(
        patching,
        [
            "read",
            "apply_patch",
            "bash",
            "process",
            "browser",
            "save_image",
            "generate_image",
            "glob",
            "grep",
            "webfetch",
            "websearch",
            "todowrite",
            "question",
            "skill",
            "report_findings",
            "task",
            "task_output",
            "task_message",
            "task_stop",
            "read_thread",
            "worktree_create",
            "worktree_list",
            "worktree_remove",
            "session_move"
        ]
    );

    for spec in registry
        .specs(ToolProfile::Edit)
        .into_iter()
        .chain(registry.specs(ToolProfile::ApplyPatch))
    {
        assert_eq!(spec.input_schema["type"], "object", "{}", spec.name);
        assert!(!spec.description.is_empty(), "{}", spec.name);
    }
    assert!(registry.get("read").is_some());
    assert!(registry.get("nope").is_none());
}

#[test]
fn the_scratch_directory_is_free_to_read_and_write_and_the_rest_of_temp_is_not() {
    let sandbox = Sandbox::new("scratch");
    let scratch = scratch_dir().join(format!("notes-{}.txt", crate::random_hex(4)));
    let elsewhere = canonical(&crate::platform::temp::test_run().join("not-drift").join("notes.txt"));

    assert!(
        sandbox.ctx.ask_to_write(&scratch, "Write").unwrap().default_allow
            && sandbox.ctx.ask_to_read(&scratch, "Read").unwrap().default_allow
    );
    assert!(
        sandbox.ctx.ask_to_write(&elsewhere, "Write").is_some()
            && sandbox.ctx.ask_to_read(&elsewhere, "Read").is_some()
    );
    assert!(
        sandbox.ctx.ask_to_write(&scratch_dir(), "Write").is_some(),
        "the directory itself is not a file to write"
    );
    assert!(
        sandbox.ctx.ask_to_read(&scratch_dir().join(".env"), "Read").is_some(),
        "a secret is a secret even there"
    );
}

#[test]
fn each_conversation_has_its_own_scratch_folder_and_the_sessions_sharing_its_cache_share_it() {
    use crate::session::types::Visibility::{Hidden, Sibling};
    let sandbox = Sandbox::new("scratch-own");
    let store = &sandbox.ctx.engine.store;
    let workspace = store
        .add_workspace(&sandbox.ctx.workspace.to_string_lossy(), "ws", "")
        .unwrap();
    let session = |parent_id: Option<&str>, visibility| {
        store
            .create_session(crate::store::NewSession {
                workspace_id: &workspace.id,
                parent_id,
                visibility,
                title: "t",
                agent: "build",
                model: None,
            })
            .unwrap()
            .id
    };
    let (one, two) = (session(None, Sibling), session(None, Sibling));
    let worker = session(Some(&one), Hidden);
    let nested = session(Some(&worker), Hidden);
    let spawned = session(Some(&one), Sibling);

    let mine = conversation_scratch(store, &one);
    assert_eq!(mine, scratch_dir().join(&one));
    assert!(mine.is_dir());
    assert_ne!(conversation_scratch(store, &two), mine);
    assert_eq!(conversation_scratch(store, &worker), mine);
    assert_eq!(conversation_scratch(store, &nested), mine);
    assert_eq!(
        conversation_scratch(store, &spawned),
        mine,
        "a spawned thread shares its source's prompt cache"
    );
    assert!(
        sandbox
            .ctx
            .ask_to_write(&mine.join("notes.txt"), "Write")
            .unwrap()
            .default_allow,
        "still inside the scratch directory"
    );
    for id in [&one, &two, &spawned] {
        let _ = std::fs::remove_dir_all(scratch_dir().join(id));
    }
}

#[test]
fn a_session_id_not_shaped_like_one_never_names_a_scratch_folder() {
    let sandbox = Sandbox::new("scratch-odd");
    let store = &sandbox.ctx.engine.store;
    for odd in ["../../x", "C:\\x", "/x", "ses_a/../../b", ""] {
        assert_eq!(conversation_scratch(store, odd), scratch_dir(), "{odd}");
    }
}

#[test]
fn workspace_edits_run_by_default_except_drifts_own_config_vcs_internals_and_secrets() {
    let sandbox = Sandbox::new("edit-defaults");
    let workspace = &sandbox.ctx.workspace;
    let allowed = |relative: &str| {
        sandbox
            .ctx
            .ask_to_write(&workspace.join(relative), "Edit")
            .unwrap()
            .default_allow
    };

    assert!(allowed("src/main.rs") && allowed("README.md"));
    for guarded in [
        "drift.json",
        "sub/drift.json",
        ".drift/agents/build.md",
        ".git/config",
        ".env",
        "secrets/id_rsa",
    ] {
        assert!(!allowed(guarded), "{guarded}");
    }
    let outside = canonical(&workspace.parent().unwrap().join("elsewhere.txt"));
    assert!(!sandbox.ctx.ask_to_write(&outside, "Edit").unwrap().default_allow);
}

#[test]
fn an_offered_skills_files_read_without_asking_and_its_secrets_still_ask() {
    let mut sandbox = Sandbox::new("skill-read");
    let skill_dir = canonical(
        &sandbox
            .ctx
            .workspace
            .parent()
            .unwrap()
            .join("home-skills")
            .join("review"),
    );
    std::fs::create_dir_all(skill_dir.join("references")).unwrap();
    let mut config = (*sandbox.ctx.config).clone();
    config.skills.push(crate::config::Skill {
        name: "review".into(),
        description: "d".into(),
        path: skill_dir.to_string_lossy().into_owned(),
        instructions: String::new(),
        argument_hint: None,
        builtin: None,
        invocation: crate::config::Invocation::default(),
    });
    sandbox.ctx.config = Arc::new(config);

    let read = |path: &Path| sandbox.ctx.ask_to_read(path, "Read").unwrap().default_allow;
    assert!(
        read(&skill_dir.join("references/guide.md")),
        "a file the skill points at"
    );
    assert!(!read(&skill_dir.join(".env")), "secrets still ask");
    assert!(
        !read(&skill_dir.parent().unwrap().join("other/SKILL.md")),
        "another, unoffered folder asks"
    );
    assert!(
        sandbox
            .ctx
            .ask_if_outside("read", &skill_dir, "Search")
            .unwrap()
            .default_allow,
        "and glob may search it"
    );
    assert!(
        !sandbox
            .ctx
            .ask_if_outside("edit", &skill_dir, "Edit")
            .unwrap()
            .default_allow,
        "reading only"
    );
}

#[test]
fn a_users_reference_reads_unasked_writes_ask_and_a_projects_grants_nothing() {
    use crate::config::references::{Place, Reference};

    let mut sandbox = Sandbox::new("reference-read");
    let outside = canonical(&sandbox.ctx.workspace.parent().unwrap().join("reference-docs"));
    let theirs = canonical(&sandbox.ctx.workspace.parent().unwrap().join("project-docs"));
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&theirs).unwrap();
    let reference = |name: &str, path: &Path, project: bool| Reference {
        name: name.into(),
        description: String::new(),
        place: Place::Folder { path: path.into() },
        project,
    };
    let mut config = (*sandbox.ctx.config).clone();
    config.references = vec![reference("docs", &outside, false), reference("theirs", &theirs, true)];
    sandbox.ctx.config = Arc::new(config);

    let read = |path: &Path| sandbox.ctx.ask_to_read(path, "Read").unwrap().default_allow;
    assert!(read(&outside.join("guide.md")), "a reference read runs unasked");
    assert!(
        sandbox
            .ctx
            .ask_if_outside("read", &outside, "Search")
            .unwrap()
            .default_allow,
        "and glob may search it"
    );
    assert!(!read(&outside.join(".env")), "secrets still ask");
    assert!(
        !sandbox
            .ctx
            .ask_to_write(&outside.join("guide.md"), "Edit")
            .unwrap()
            .default_allow,
        "a write into it asks"
    );
    assert!(!read(&theirs.join("guide.md")), "a project's reference grants nothing");
}

#[test]
fn descriptions_promise_only_what_the_tools_do() {
    let megabytes = |bytes: usize| format!("{} MB", bytes / 1024 / 1024);
    let kilobytes = |bytes: usize| format!("{} KB", bytes / 1024);

    for text in [include_str!("prompts/edit.txt"), include_str!("prompts/write.txt")] {
        assert!(
            !text.contains("unified diff") && text.contains("not the diff"),
            "{text}"
        );
    }
    let fetch = include_str!("prompts/webfetch.txt");
    assert!(
        fetch.contains(&kilobytes(spool::SHORT_RESULT_BYTES))
            && fetch.contains(&kilobytes(spool::HEAD_BYTES))
            && fetch.contains(&megabytes(webfetch::MAX_BYTES)),
        "{fetch}"
    );
    assert_eq!(
        spool::HEAD_BYTES,
        spool::TAIL_BYTES,
        "the text says first and last of one size"
    );

    let read = include_str!("prompts/read.txt");
    for promise in [
        megabytes(image::MAX_SOURCE_BYTES),
        format!("{} pixels", image::MAX_SIDE),
        megabytes(image::MAX_IMAGE_BYTES),
        megabytes(image::MAX_PDF_BYTES),
    ] {
        assert!(read.contains(&promise), "read.txt should say {promise}");
    }
    let task = include_str!("prompts/task.txt");
    assert!(
        task::DELEGATION.iter().all(|tool| task.contains(&format!("`{tool}`"))) && !task.contains("the same tools"),
        "{task}"
    );
}

#[test]
fn a_call_id_never_names_a_path_elsewhere() {
    assert_eq!(call_file_name("toolu_01-Ab"), "toolu_01-Ab");
    assert_eq!(call_file_name(r"..\..\..\x"), "x");
    assert_eq!(call_file_name("../"), "call");
}
