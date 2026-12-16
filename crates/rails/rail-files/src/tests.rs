use super::*;
use crate::paths::tests::sandbox;
use router::{Approver, ToolImage};
use std::sync::Mutex;

/// Answers every card the same way and keeps what it was shown.
struct Cards {
    answer: bool,
    seen: Mutex<Vec<String>>,
}

impl Approver for Cards {
    fn approve(&self, _: &'static str, description: String, _: String, _: Vec<String>, _: Option<ToolImage>) -> BoxFuture<'static, bool> {
        self.seen.lock().unwrap().push(description);
        let a = self.answer;
        Box::pin(async move { a })
    }
}

fn ctx(answer: bool) -> (ToolContext, Arc<Cards>) {
    let cards = Arc::new(Cards { answer, seen: Mutex::new(Vec::new()) });
    (ToolContext { approver: cards.clone() }, cards)
}

fn tool(cfg: &Config, name: &str) -> Arc<dyn Tool> {
    FilesRail::new(cfg.clone()).tools().into_iter().find(|t| t.name() == name).unwrap()
}

async fn run(cfg: &Config, name: &str, input: Value, answer: bool) -> (ToolResult, Vec<String>) {
    let (ctx, cards) = ctx(answer);
    let r = tool(cfg, name).call_with(input, ctx).await;
    let seen = cards.seen.lock().unwrap().clone();
    (r, seen)
}

#[test]
fn replace_text_rules() {
    assert_eq!(replace_text("a b a", "b", "c", false).unwrap(), ("a c a".into(), 1));
    assert!(replace_text("a b a", "a", "c", false).unwrap_err().contains("2 times"));
    assert_eq!(replace_text("a b a", "a", "c", true).unwrap(), ("c b c".into(), 2));
    assert!(replace_text("a b", "x", "y", false).unwrap_err().contains("wasn't found"));
    assert!(replace_text("a b", "", "y", false).is_err());
    assert!(replace_text("a b", "a", "a", false).is_err());
    // Windows line endings still match text written with \n.
    assert_eq!(replace_text("one\r\ntwo\r\n", "one\ntwo", "1\n2", false).unwrap(), ("1\r\n2\r\n".into(), 1));
}

#[test]
fn globs() {
    assert!(glob_match("*.pdf", "Invoice.PDF"));
    assert!(glob_match("inv-??.txt", "inv-07.txt"));
    assert!(!glob_match("*.pdf", "a.pdf.txt"));
    assert!(glob_match("*report*", "2026 Report final.docx"));
    assert!(name_matches("tax", "Taxes 2026"));
}

#[tokio::test]
async fn write_asks_shows_content_and_creates() {
    let (data, cfg) = sandbox("write");
    let (r, cards) = run(&cfg, "file_write", json!({"path": "notes/todo.txt", "content": "milk\neggs\n"}), true).await;
    r.unwrap();
    assert_eq!(std::fs::read_to_string(data.join("files/notes/todo.txt")).unwrap(), "milk\neggs\n");
    assert_eq!(cards.len(), 1);
    assert!(cards[0].contains("Create") && cards[0].contains("todo.txt") && cards[0].contains("+ milk"), "{}", cards[0]);
    assert!(cards[0].contains("creating the folder"), "{}", cards[0]);

    // Existing files need overwrite: true, and the card shows a diff.
    let (r, _) = run(&cfg, "file_write", json!({"path": "notes/todo.txt", "content": "x"}), true).await;
    assert!(r.unwrap_err().contains("already exists"));
    let (r, cards) =
        run(&cfg, "file_write", json!({"path": "notes/todo.txt", "content": "milk\nbread\n", "overwrite": true}), true).await;
    r.unwrap();
    assert!(cards[0].contains("- eggs") && cards[0].contains("+ bread"), "{}", cards[0]);
    assert_eq!(std::fs::read_to_string(data.join("files/notes/todo.txt")).unwrap(), "milk\nbread\n");
}

#[tokio::test]
async fn declined_changes_leave_files_alone() {
    let (data, cfg) = sandbox("decline");
    let (r, cards) = run(&cfg, "file_write", json!({"path": "a.txt", "content": "hi"}), false).await;
    assert!(r.unwrap_err().contains("declined"));
    assert_eq!(cards.len(), 1);
    assert!(!data.join("files/a.txt").exists());
    std::fs::write(data.join("files/b.txt"), "keep").unwrap();
    let (r, _) = run(&cfg, "file_delete", json!({"path": "b.txt"}), false).await;
    assert!(r.is_err());
    assert!(data.join("files/b.txt").exists());
}

#[tokio::test]
async fn refused_paths_never_reach_the_user() {
    let (_data, cfg) = sandbox("refuse");
    for (name, input) in [
        ("file_write", json!({"path": "~/.ssh/authorized_keys", "content": "x"})),
        ("file_write", json!({"path": "../policy.json", "content": "{}"})),
        ("file_delete", json!({"path": "~"})),
        ("file_edit", json!({"path": "/etc/hosts", "old_text": "a", "new_text": "b"})),
    ] {
        let (r, cards) = run(&cfg, name, input.clone(), true).await;
        assert!(r.is_err(), "{name} {input} should fail");
        assert!(cards.is_empty(), "{name} {input} asked the user");
    }
}

#[tokio::test]
async fn new_files_in_the_workspace_files_folder_dont_ask() {
    let (data, cfg) = sandbox("free");
    let dl = data.join("workspace/Files");
    let (r, cards) = run(&cfg, "file_write", json!({"path": dl.join("summary.md").to_str().unwrap(), "content": "# Hi"}), true).await;
    assert!(r.unwrap().content.contains("don't need the user's approval"));
    assert!(cards.is_empty());
    // Replacing one does.
    let (r, cards) =
        run(&cfg, "file_write", json!({"path": dl.join("summary.md").to_str().unwrap(), "content": "# Bye", "overwrite": true}), true).await;
    r.unwrap();
    assert_eq!(cards.len(), 1);
    // The workspace's other folders ask too.
    let shots = data.join("workspace/Screenshots");
    std::fs::create_dir_all(&shots).unwrap();
    let (r, cards) = run(&cfg, "file_write", json!({"path": shots.join("a.txt").to_str().unwrap(), "content": "x"}), true).await;
    r.unwrap();
    assert_eq!(cards.len(), 1);
}

#[tokio::test]
async fn edit_shows_the_changed_lines() {
    let (data, cfg) = sandbox("edit");
    let f = data.join("files/todo.txt");
    std::fs::write(&f, "1. Call the dentist\n2. Pay the water bill\n3. Return books\n").unwrap();
    let (r, cards) =
        run(&cfg, "file_edit", json!({"path": "~/todo.txt", "old_text": "water bill", "new_text": "electric bill"}), true).await;
    r.unwrap();
    assert!(cards[0].contains("- 2. Pay the water bill") && cards[0].contains("+ 2. Pay the electric bill"), "{}", cards[0]);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "1. Call the dentist\n2. Pay the electric bill\n3. Return books\n");
    let (r, cards) = run(&cfg, "file_edit", json!({"path": "~/todo.txt", "old_text": "nope", "new_text": "x"}), true).await;
    assert!(r.is_err() && cards.is_empty());
}

#[tokio::test]
async fn delete_goes_to_the_sandbox_trash() {
    let (data, cfg) = sandbox("delete");
    std::fs::create_dir_all(data.join("files/old")).unwrap();
    std::fs::write(data.join("files/old/draft.txt"), "bye").unwrap();
    let (r, cards) = run(&cfg, "file_delete", json!({"path": "old"}), true).await;
    r.unwrap();
    assert!(cards[0].contains("Move to the Trash") && cards[0].contains("1 files"), "{}", cards[0]);
    assert!(!data.join("files/old").exists());
    assert!(data.join("Trash/files/old/draft.txt").exists());
    assert!(data.join("Trash/info/old.trashinfo").exists());
}

#[tokio::test]
async fn move_mkdir_read_list_and_search() {
    let (data, cfg) = sandbox("misc");
    let files = data.join("files");
    run(&cfg, "file_mkdir", json!({"path": "Recipes"}), true).await.0.unwrap();
    assert!(files.join("Recipes").is_dir());
    std::fs::write(files.join("pancakes.txt"), "2 eggs\nflour\na pinch of nutmeg\n").unwrap();
    std::fs::write(files.join(".hidden"), "nope").unwrap();
    let (r, cards) = run(&cfg, "file_move", json!({"from": "pancakes.txt", "to": "Recipes"}), true).await;
    r.unwrap();
    assert!(cards[0].contains("→"), "{}", cards[0]);
    assert!(files.join("Recipes/pancakes.txt").exists());
    let (r, _) = run(&cfg, "file_move", json!({"from": "Recipes", "to": "Recipes/inner"}), true).await;
    assert!(r.is_err());

    let read = tool(&cfg, "file_read").call(json!({"path": "Recipes/pancakes.txt", "offset": 2, "limit": 1})).await.unwrap();
    assert!(read.content.contains("     2\tflour") && !read.content.contains("eggs"), "{}", read.content);
    assert!(read.content.contains("Pass offset: 3"), "{}", read.content);

    let list = tool(&cfg, "file_list").call(json!({})).await.unwrap();
    assert!(list.content.contains("Recipes/") && !list.content.contains(".hidden"), "{}", list.content);
    assert!(list.content.contains("1 hidden or private"), "{}", list.content);

    let found = tool(&cfg, "file_search").call(json!({"contains": "NUTMEG"})).await.unwrap();
    assert!(found.content.contains("Recipes/pancakes.txt:3: a pinch of nutmeg"), "{}", found.content);
    let found = tool(&cfg, "file_search").call(json!({"name": "*.txt"})).await.unwrap();
    assert!(found.content.contains("pancakes.txt"), "{}", found.content);
}

#[tokio::test]
async fn replacing_a_big_file_doesnt_read_it() {
    let (data, cfg) = sandbox("bigwrite");
    let f = data.join("files/huge.log");
    // Sparse: big by its size, nothing on disk.
    std::fs::File::create(&f).unwrap().set_len(MAX_TEXT + 1024 * 1024).unwrap();
    let (r, cards) = run(&cfg, "file_write", json!({"path": "huge.log", "content": "short now\n", "overwrite": true}), true).await;
    r.unwrap();
    assert!(cards[0].contains("replaces a 6.0 MB file") && !cards[0].contains("- "), "{}", cards[0]);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "short now\n");
}

#[tokio::test]
async fn a_long_first_line_is_cut() {
    let (data, cfg) = sandbox("longline");
    std::fs::write(data.join("files/min.js"), format!("{}\nsecond\n", "é".repeat(100_000))).unwrap();
    let read = tool(&cfg, "file_read").call(json!({"path": "min.js", "max_chars": 2000})).await.unwrap();
    assert!(read.content.len() <= 2000, "{} bytes", read.content.len());
    assert!(read.content.contains("line 1 was cut"), "{}", read.content);
    assert!(read.content.contains("Pass offset: 2"), "{}", read.content);
    // Later lines are left for the next read.
    let read = tool(&cfg, "file_read").call(json!({"path": "min.js", "offset": 2})).await.unwrap();
    assert!(read.content.contains("     2\tsecond"), "{}", read.content);
}

#[tokio::test]
async fn pipes_and_sockets_arent_read() {
    let (data, cfg) = sandbox("special");
    let _sock = std::os::unix::net::UnixListener::bind(data.join("files/app.sock")).unwrap();
    let r = tool(&cfg, "file_read").call(json!({"path": "app.sock"})).await;
    assert!(r.unwrap_err().contains("isn't a regular file"));
    let (r, cards) = run(&cfg, "file_edit", json!({"path": "app.sock", "old_text": "a", "new_text": "b"}), true).await;
    assert!(r.unwrap_err().contains("isn't a regular file") && cards.is_empty());
    let (r, cards) = run(&cfg, "file_write", json!({"path": "app.sock", "content": "x", "overwrite": true}), true).await;
    assert!(r.unwrap_err().contains("isn't a regular file") && cards.is_empty());
}

#[test]
fn moving_across_drives_never_leaves_a_partial_file() {
    let (data, _) = sandbox("across");
    let dir = data.join("files");
    let (from, to) = (dir.join("a.txt"), dir.join("b.txt"));
    std::fs::write(&from, "hello").unwrap();
    move_across(&from, &to).unwrap();
    assert!(!from.exists());
    assert_eq!(std::fs::read_to_string(&to).unwrap(), "hello");

    // Something appeared at the destination: it stays, and so does the original.
    std::fs::write(&from, "new").unwrap();
    assert!(move_across(&from, &to).unwrap_err().contains("appeared"));
    assert_eq!(std::fs::read_to_string(&to).unwrap(), "hello");
    assert_eq!(std::fs::read_to_string(&from).unwrap(), "new");

    // A failed copy leaves nothing behind.
    assert!(move_across(&dir.join("missing.txt"), &dir.join("c.txt")).is_err());
    let mut left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
    left.sort();
    assert_eq!(left, ["a.txt", "b.txt"]);
}

#[tokio::test]
async fn long_file_names_can_be_replaced() {
    let (data, cfg) = sandbox("longname");
    // 250 bytes: room for the name, but not for one built from it.
    let name = format!("{}.txt", "n".repeat(246));
    std::fs::write(data.join("files").join(&name), "old\n").unwrap();
    let (r, _) = run(&cfg, "file_write", json!({"path": name.clone(), "content": "new\n", "overwrite": true}), true).await;
    r.unwrap();
    let (r, _) = run(&cfg, "file_edit", json!({"path": name.clone(), "old_text": "new", "new_text": "newer"}), true).await;
    r.unwrap();
    assert_eq!(std::fs::read_to_string(data.join("files").join(&name)).unwrap(), "newer\n");
    assert_eq!(std::fs::read_dir(data.join("files")).unwrap().count(), 1, "a temporary file was left behind");
}

/// Runs a tool that must succeed and returns the one change it logged.
async fn change_of(cfg: &Config, name: &str, input: Value) -> FileChange {
    let (r, _) = run(cfg, name, input, true).await;
    let mut changes = r.unwrap().changes;
    assert_eq!(changes.len(), 1, "{name} should log one change");
    changes.remove(0)
}

#[tokio::test]
async fn every_change_is_logged_and_undone() {
    let (data, cfg) = sandbox("undo");
    let home = data.join("files");
    // A new file: undo sends it to the Trash.
    let c = change_of(&cfg, "file_write", json!({"path": "~/new.txt", "content": "hello"})).await;
    assert_eq!(c, FileChange::Created { path: home.join("new.txt"), hash: undo::hash(b"hello") });
    let (back, line) = undo::undo(&cfg, &c).unwrap();
    assert!(line.contains("to the Trash"), "{line}");
    assert!(!home.join("new.txt").exists());
    // ...and undoing the undo brings it back.
    undo::undo(&cfg, &back).unwrap();
    assert_eq!(std::fs::read_to_string(home.join("new.txt")).unwrap(), "hello");

    // An edit: the old text comes back, unless the file changed since.
    std::fs::write(home.join("todo.txt"), "milk\n").unwrap();
    let c = change_of(&cfg, "file_edit", json!({"path": "~/todo.txt", "old_text": "milk", "new_text": "oat milk"})).await;
    std::fs::write(home.join("todo.txt"), "oat milk\nbread\n").unwrap();
    assert!(undo::undo(&cfg, &c).unwrap_err().contains("changed since"));
    std::fs::write(home.join("todo.txt"), "oat milk\n").unwrap();
    undo::undo(&cfg, &c).unwrap();
    assert_eq!(std::fs::read_to_string(home.join("todo.txt")).unwrap(), "milk\n");

    // A replace.
    let c = change_of(&cfg, "file_write", json!({"path": "~/todo.txt", "content": "eggs\n", "overwrite": true})).await;
    undo::undo(&cfg, &c).unwrap();
    assert_eq!(std::fs::read_to_string(home.join("todo.txt")).unwrap(), "milk\n");

    // A move goes back; not if something took the old place.
    let c = change_of(&cfg, "file_move", json!({"from": "~/todo.txt", "to": "~/list.txt"})).await;
    undo::undo(&cfg, &c).unwrap();
    assert!(home.join("todo.txt").exists() && !home.join("list.txt").exists());

    // A delete comes back out of the Trash, info file and all.
    let c = change_of(&cfg, "file_delete", json!({"path": "~/todo.txt"})).await;
    assert!(!home.join("todo.txt").exists());
    let FileChange::Trashed { trashed_as: Some(item), .. } = &c else { panic!("{c:?}") };
    undo::undo(&cfg, &c).unwrap();
    assert_eq!(std::fs::read_to_string(home.join("todo.txt")).unwrap(), "milk\n");
    assert!(!item.exists());
    let info = data.join("Trash/info").join(format!("{}.trashinfo", item.file_name().unwrap().to_string_lossy()));
    assert!(!info.exists());

    // New folders: removed while empty, up to the highest one made.
    let c = change_of(&cfg, "file_mkdir", json!({"path": "~/a/b/c"})).await;
    assert_eq!(c, FileChange::MadeDir { path: home.join("a/b/c"), top: home.join("a") });
    std::fs::write(home.join("a/b/c/keep.txt"), "x").unwrap();
    assert!(undo::undo(&cfg, &c).unwrap_err().contains("isn't empty"));
    std::fs::remove_file(home.join("a/b/c/keep.txt")).unwrap();
    let (back, _) = undo::undo(&cfg, &c).unwrap();
    assert!(!home.join("a").exists());
    assert_eq!(back, FileChange::RemovedDir { path: home.join("a") });
}

#[tokio::test]
async fn undo_keeps_to_the_allowed_folders() {
    let (_, cfg) = sandbox("undo-paths");
    // A change naming a path outside the sandbox (say, a tampered log).
    let outside = FileChange::Created { path: "/etc/hosts".into(), hash: String::new() };
    assert!(undo::undo(&cfg, &outside).is_err());
    let trashed = FileChange::Trashed { path: "/etc/x".into(), trashed_as: Some("/tmp/files/x".into()) };
    assert!(undo::undo(&cfg, &trashed).is_err());
}

#[test]
fn approval_rechecks_identity_even_with_identical_bytes_and_rejects_pipes() {
    let (dir, cfg) = sandbox("identity");
    let path = cfg.base.join("notes");
    std::fs::write(&path, "same").unwrap();
    let cfg = Arc::new(cfg);
    let edit = EditFile::plan(cfg.clone(), json!({"path":"notes","old_text":"same","new_text":"new"})).unwrap();
    let replace = WriteFile::plan(cfg.clone(), json!({"path":"notes","overwrite":true,"content":"new"})).unwrap();
    std::fs::rename(&path, cfg.base.join("old")).unwrap();
    std::fs::write(&path, "same").unwrap();
    assert!((edit.apply)().is_err());
    assert!((replace.apply)().is_err());
    let meta = std::fs::metadata(&path).unwrap();
    let delete = DeleteFile::plan(cfg.clone(), json!({"path":"notes"})).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(std::process::Command::new("mkfifo").arg(&path).status().unwrap().success());
    assert!(paths::regular(&path, &meta).is_err());
    assert!((delete.apply)().is_err());
    assert!(undo::undo(&cfg, &FileChange::Replaced { path, before: Some(vec![]), hash: String::new() }).is_err());
    let create = WriteFile::plan(cfg.clone(), json!({"path":"next/file","content":"new"})).unwrap();
    std::os::unix::fs::symlink(&dir, cfg.base.join("next")).unwrap();
    assert!((create.apply)().is_err());
    assert!(!dir.join("file").exists());
}

#[test]
fn refuse_creation_in_replaced_directory() {
    let (_, cfg) = sandbox("new-parent");
    let parent = cfg.base.join("notes");
    std::fs::create_dir(&parent).unwrap();
    let plan = WriteFile::plan(Arc::new(cfg), json!({"path":"notes/new","content":"new"})).unwrap();
    std::fs::rename(&parent, parent.with_file_name("old")).unwrap();
    std::fs::create_dir(&parent).unwrap();
    assert!((plan.apply)().is_err());
    assert!(!parent.join("new").exists());
}
