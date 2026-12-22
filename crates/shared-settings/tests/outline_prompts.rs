//! The outline prompts use the files, the cache and the repair of the
//! summary prompts, in a folder and with settings of their own.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use shared_settings::cache::read_cache;
use shared_settings::file::{SharedValue, save_settings};
use shared_settings::join::{JoinKind, join_folder};
use shared_settings::prompts::{
    PromptKind, create_prompt, prompts_folder, repair_prompts, scan_prompts,
};
use shared_settings::view::{ActivePrompt, SharedView, refresh};
use tempfile::TempDir;

struct Setup {
    root: TempDir,
    cache: TempDir,
}

impl Setup {
    fn new() -> Self {
        let (root, cache) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        join_folder(root.path(), cache.path(), JoinKind::SameFolder).unwrap();
        Self { root, cache }
    }

    fn root(&self) -> &Path {
        self.root.path()
    }

    fn view(&self) -> SharedView {
        refresh(self.root(), self.cache.path())
    }
}

#[test]
fn a_new_folder_uses_the_built_in_outline_with_every_outline_off() {
    let setup = Setup::new();
    let view = setup.view();
    assert_eq!(
        view.outline.active,
        ActivePrompt::BuiltIn(summarize::prompts::topic_outline())
    );
    assert!(view.fields.type_outline_map().is_empty());
}

#[test]
fn an_outline_prompt_is_not_a_summary_prompt() {
    let setup = Setup::new();
    let made = create_prompt(PromptKind::Outline, setup.root(), "Scenes", "Loot.").unwrap();
    // Each kind has its own names.
    create_prompt(PromptKind::Summary, setup.root(), "Scenes", "Recap.").unwrap();
    let choices = BTreeMap::from([("Pathfinder".to_string(), made.id.clone())]);
    save_settings(
        setup.root(),
        &[
            SharedValue::ActiveOutlinePrompt(made.id.clone()),
            SharedValue::NoteTypeOutlinePrompts(choices),
            SharedValue::NoteTypeOutlines(BTreeMap::from([("Pathfinder".to_string(), true)])),
        ],
    )
    .unwrap();
    let view = setup.view();
    assert_eq!(view.outline.active.prompt().unwrap().text, "Loot.");
    assert_eq!(
        view.outline.type_prompts[&made.id].prompt().unwrap().text,
        "Loot."
    );
    assert_eq!(view.prompts.len(), 1);
    assert_eq!(view.prompts[0].text, "Recap.");
    assert!(view.fields.unknown_values().is_empty());
}

#[test]
fn a_deleted_outline_prompt_leaves_the_settings_after_the_wait() {
    let setup = Setup::new();
    let made = create_prompt(PromptKind::Outline, setup.root(), "Scenes", "Loot.").unwrap();
    save_settings(
        setup.root(),
        &[SharedValue::ActiveOutlinePrompt(made.id.clone())],
    )
    .unwrap();
    setup.view();
    std::fs::remove_file(prompts_folder(PromptKind::Outline, setup.root()).join(&made.file_name))
        .unwrap();
    let missing = BTreeSet::from([made.id.clone()]);
    assert_eq!(setup.view().outline.missing_prompts, missing);
    // The repair of the other kind does not touch the outline settings.
    repair_prompts(PromptKind::Summary, setup.root(), &missing).unwrap();
    assert_eq!(
        setup.view().fields.active_outline_prompt.known(),
        Some(&made.id)
    );
    repair_prompts(PromptKind::Outline, setup.root(), &missing).unwrap();
    assert_eq!(
        setup
            .view()
            .fields
            .active_outline_prompt
            .known()
            .map(String::as_str),
        Some(summarize::prompts::TOPIC_OUTLINE_ID)
    );
}

#[test]
fn a_change_of_folder_brings_the_outline_prompts() {
    let setup = Setup::new();
    create_prompt(PromptKind::Outline, setup.root(), "Scenes", "Loot.").unwrap();
    setup.view();
    assert_eq!(
        read_cache(setup.cache.path())
            .unwrap()
            .outline
            .prompts
            .len(),
        1
    );
    let other = TempDir::new().unwrap();
    join_folder(other.path(), setup.cache.path(), JoinKind::ChangeOfFolder).unwrap();
    let scan = scan_prompts(PromptKind::Outline, other.path()).unwrap();
    assert_eq!(scan.prompts[0].text, "Loot.");
    assert!(
        scan_prompts(PromptKind::Summary, other.path())
            .unwrap()
            .prompts
            .is_empty()
    );
}
