<p align="center">
  <img src="assets/banner.jpg" alt="skillwake: Keep skills dormant. Wake only what matches." width="100%">
</p>

<p align="center">
  <strong>Stop paying for 200 skills every time you start a chat.</strong><br>
  Keep your Agent Skills (<code>SKILL.md</code>) asleep on disk and wake only the ones your prompt actually needs, in ~15 ms, with no background server and no extra AI calls.
</p>

---

## The problem

If you use Claude Code, Cursor, Codex, OpenCode, or Antigravity with a big folder of `SKILL.md` files, you eventually hit two walls:

1. **Every new chat starts heavy.** Even though agents only read a full `SKILL.md` when triggered, they still load *every* skill's name and description into the system prompt at startup. At 150 to 200 skills, that is **10,000 to 25,000 tokens burned on turn 1** before you have even typed a question.
2. **Skills quietly stop triggering.** Tools like Claude Code cap how much skill metadata fits in the system prompt (~1% of context). Once you cross that line, overflow skills get stripped down to their names alone and silently stop auto-routing.

## How `skillwake` fixes it

Keep the **10 to 15 skills you use every day** in your normal active folder. Put the other 50, 100, or 300 specialist skills in a dormant folder.

When you send a prompt, `skillwake` checks it against your dormant folder in **~15 ms** and hands the agent only the 1 to 4 skills that actually match. If nothing matches, it stays completely silent.

* **No background process:** runs when a prompt arrives, exits in ~15 ms, and uses 0 MB of RAM between turns.
* **No API keys, no embeddings, no local model:** pure local matching in one **2.3 MB** Rust binary.
* **Works everywhere:** built-in hook modes for **Claude Code** and **Antigravity CLI**, a plain CLI for scripts, and an optional **MCP server** mode for Cursor, Codex, Windsurf, or OpenCode.

## Real numbers

Measured on a real 196-skill library (14 always-active skills, 182 dormant skills, ThinkPad T14 Gen 1 running Linux):

| What we measured | Result |
| :--- | :--- |
| Startup skill-listing tokens | `~21,329` down to `~1,736` (**91.9% smaller**, ~19.6k tokens saved per session) |
| First run (builds index + searches) | **~22 ms** |
| Normal warm lookup / hook | **~14 to 15 ms** median |
| Background RAM used | **0 MB** (no daemon) |
| Compiled binary size | **2.3 MB** (3 crates: `regex`, `serde`, `serde_json`) |

## Why it works better than a basic keyword search

A naive search script breaks fast once your skills overlap. `skillwake` handles the edge cases that usually cause false matches:

* **Ignores "NOT for..." warnings.** If Skill A says *"NOT for database migrations (use db-migrate)"*, `skillwake` strips that negative clause before indexing so asking for a database migration never wakes Skill A by mistake.
* **Reads multiline YAML descriptions.** Handles `>`, `>-`, `|`, and `|-` frontmatter blocks cleanly.
* **Respects manual-only skills.** The hook only suggests a skill marked `disable-model-invocation: true` when you type its `/skill-name`. You can still look it up with `skillwake find`.
* **Prioritises explicit requests.** A `/skill-name` outranks mentions of other skills. Quoted phrases like `'go live'` can trigger a match even in a short prompt.
* **Cuts noise and repeats.** The hook skips active skills and suggests each declared skill name at most once per prompt. With a session ID, it also skips previous suggestions without filling their slots with weaker matches. Plain stdin and events without an ID are stateless.
* **Refreshes the index automatically.** The next lookup detects added or removed files and changes to file size or modification time. If an edit preserves both size and timestamp, remove `corpus-cache.json` at the path shown by `skillwake stats` to force a rebuild.

## Install

### macOS and Linux (prebuilt binary, no Rust needed)

```bash
curl -fsSL https://raw.githubusercontent.com/Threadm-ind/skillwake/master/install.sh | sh
```

Installs to `~/.local/bin/skillwake` and checks the SHA-256 hash before replacing anything. Set `SKILLWAKE_INSTALL_DIR` to change the target folder or `SKILLWAKE_VERSION=v0.2.0` to pin a release.

### Windows (prebuilt binary)

Download `skillwake-x86_64-pc-windows-msvc.zip` from the [Releases](https://github.com/Threadm-ind/skillwake/releases/latest) page and put `skillwake.exe` somewhere on your `PATH`.

### Build from source (needs Rust 1.85+)

```bash
cargo install --git https://github.com/Threadm-ind/skillwake
```

Or clone and build locally:

```bash
git clone https://github.com/Threadm-ind/skillwake.git
cd skillwake
cargo install --path .
```

## Quick start (takes 2 minutes)

### Step 1: Split your skills into two folders

Keep your ~10 everyday skills where your agent already loads them (for example `~/.claude/skills`), and move the rest to a dormant folder (for example `~/.dormant-skills`).

Check how many tokens you just saved:

```bash
skillwake stats --dir ~/.dormant-skills --active-dir ~/.claude/skills
```

Save those folders once in `~/.config/skillwake/config.json` so you never have to repeat the flags:

```json
{
  "dirs": ["~/.dormant-skills"],
  "active_dirs": ["~/.claude/skills"],
  "max_results": 4
}
```

### Step 2: Connect it to your agent

Pick whichever tool you use:

#### Claude Code (recommended: `UserPromptSubmit` hook)

Add this to `~/.claude/settings.json`:

```json
{
  "hooks": {
    "UserPromptSubmit": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "skillwake hook claude"
          }
        ]
      }
    ]
  }
}
```

Every time you send a prompt, Claude Code pipes it to `skillwake`. If dormant skills match, `skillwake` hands Claude their paths so it can read the right `SKILL.md`. If nothing matches, `skillwake` returns `{}` in ~15 ms.

#### Antigravity CLI (`PreInvocation` hook)

Antigravity lets you keep all skills in one folder and pick your core set with `include_only` in `~/.gemini/config/skills.json`. Point `skillwake` at that file in `~/.config/skillwake/config.json`:

```json
{
  "dirs": ["~/.agents/skills"],
  "skills_json": "~/.gemini/config/skills.json"
}
```

Then register the hook in `~/.gemini/config/hooks.json`:

```json
{
  "skillwake": {
    "PreInvocation": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "skillwake hook antigravity"
          }
        ]
      }
    ]
  }
}
```

Tool follow-ups inside the same user turn hit a fast prompt-hash check and exit immediately with `{}`.

#### Cursor, Codex, OpenCode, Windsurf, or any MCP client

If your tool does not support prompt hooks, run `skillwake` as a lightweight stdio MCP server:

```json
{
  "mcpServers": {
    "skillwake": {
      "command": "skillwake",
      "args": ["mcp", "--dir", "/path/to/dormant-skills"]
    }
  }
}
```

It exposes three small tools:

* `find_skills`: search your skills by task keywords, triggers, or `/skill-name`.
* `read_skill`: read the full `SKILL.md` for a discovered skill (only allows skills in your catalog; rejects arbitrary paths).
* `list_skills`: list discovered skills and whether each is active or dormant.

## Commands

```bash
skillwake find "floor plan walkthrough"          # Search all skills
skillwake find --dormant --json "docker deploy"  # Dormant skills only, as JSON
skillwake find --all                             # List every discovered skill
skillwake read <skill-name>                      # Print a skill's full SKILL.md
skillwake stats [--json]                         # Show counts and estimated token savings
skillwake hook [auto|claude|antigravity|plain]   # Run as a prompt hook (reads stdin)
skillwake mcp                                    # Run as a stdio MCP server
```

Every command accepts `--dir`, `--plugin-dir`, `--active-dir`, `--active`, `--skills-json`, `--config`, `--cache-dir`, and `--max-results` (or environment variables `SKILLWAKE_DIRS`, `SKILLWAKE_ACTIVE_DIRS`, `SKILLWAKE_ACTIVE`, `SKILLWAKE_SKILLS_JSON`, `SKILLWAKE_CACHE_DIR`, `SKILLWAKE_CONFIG`, `SKILLWAKE_MAX_RESULTS`).

## Honest limits

* **Not needed if you have under ~20 skills.** Your agent's built-in skill list is already small enough that a router adds no real gain.
* **Keyword and trigger based, not embeddings.** Because there is no neural model inside `skillwake`, a prompt that shares zero words or triggers with a skill's description will not auto-wake it. In those cases, ask the agent to run `skillwake find <topic>` (or call `find_skills` via MCP).

## License

MIT
