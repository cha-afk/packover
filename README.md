<p align="center"><img src="assets/banner.png" alt="Packover: switch accounts, keep your chats. A small window with Backup, Import and Find buttons." width="100%"></p>

# Packover

Using more than one Claude account? Packover copies your chats, skills, plugins, memory, settings and MCP servers from one account to the other in two clicks. It can also bring your Codex chats into Claude.

Unofficial tool. Not made by or affiliated with Anthropic.

## Download

Get the zip for your system from [Releases](../../releases/latest):

| System | File |
|---|---|
| Windows 10 / 11 | `packover-windows.zip` |
| macOS (Apple Silicon and Intel) | `packover-mac.zip` |
| Linux | `packover-linux.zip` |

Unzip it and open **Packover**. It is one small window.

### First launch

The app is not signed, so your system warns you once:

- **Mac:** if macOS blocks it, go to **System Settings > Privacy & Security** and click **Open Anyway**. It also asks to use your Desktop folder, where backups are kept.
- **Windows:** if SmartScreen appears, click **More info**, then **Run anyway**.
- **Linux:** run `./packover` from the unzipped folder.

## Use

1. Click **Backup**. Everything is saved to `Desktop/Claude-Backups/<date>`. To leave out chats and settings, tick **Only skills and plugins** first.
2. In Claude, sign out and sign in with your other account.
3. Quit Claude completely (Cmd+Q on Mac, Exit from the tray on Windows).
4. Click **Import**. It takes the newest backup and files every chat under the account you are signed into.
5. Open Claude again.

To move to another computer (or a remote desktop), copy the newest folder from `Claude-Backups` to `Desktop/Claude-Backups` there, then click **Import** there. Tick **Only skills and plugins** next to Import to leave the chats out, even if the backup has them. That works without signing in.

## Chats gone from the sidebar?

After switching accounts, reinstalling or updating, the Claude app can stop listing chats that are still on your computer. Click **Find** to see them, tick the ones you want and click **Restore**. Then quit Claude completely and open it again. No backup needed.

Chats you deleted in Claude don't come back. Terminal chats and older versions of a chat are listed, but not ticked.

## Continue a Codex chat in Claude

Click **Choose** to see the Codex chats on this computer, tick the ones you want and click **Add**. Then quit Claude completely and open it again. Claude asks if you trust an imported chat before it continues, because the text came from another AI.

Your messages and Codex's replies come over. Images, commands it ran and its thinking don't. It is a one-time copy: Codex keeps its own chat, and what you write there later isn't added. Archived chats, `codex exec` runs and helper agents aren't listed, and neither are chats Codex has compressed (`.jsonl.zst`, off by default).

## What it copies

- Claude Code: `~/.claude` (chats, memory, skills, plugins, settings, `CLAUDE.md`) and `~/.claude.json` (MCP servers, project settings)
- Claude desktop app: Code-tab chat list, cowork sessions and their workspaces, `claude_desktop_config.json`

With **Only skills and plugins** it copies just `~/.claude/skills`, `~/.claude/plugins` (with any data the plugins saved), marketplaces kept in `~/.claude`, and which plugins are switched on.

It never copies logins, cookies or tokens, so each account stays signed in as itself.

## Safety

- It never deletes anything. A file only replaces an older copy of itself.
- Before Import changes `~/.claude.json`, your settings, the desktop config or the plugin lists, it saves the old file next to it as `*.before-import-<date>`.
- Backups are not encrypted, and your settings can contain API keys (for MCP servers). Don't share the backup folder.
- Each backup is a full copy, so delete old ones from `Claude-Backups` now and then.

## Build from source

```bash
cargo build --release
```

On Mac, `packaging/mac-app.sh target/release/packover dist` makes the app. On Mac and Linux you can also run `packover backup` and `packover import [backup-folder]` in a terminal. Pushing a `v*` tag builds all three zips and attaches them to a GitHub release.

## Code signing policy

Windows releases are not signed yet. Once the project is accepted by SignPath, they will be signed with: Free code signing provided by [SignPath.io](https://signpath.io), certificate by [SignPath Foundation](https://signpath.org).

- Committer, reviewer and approver: [cha-afk](https://github.com/cha-afk)
- Releases are built from this repository by [GitHub Actions](.github/workflows/release.yml), and each one is approved by hand before it is signed.
- Privacy: this program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it.

## Uninstall

Nothing is installed, so delete the Packover app. Your backups stay in `Desktop/Claude-Backups` until you delete them.

## License

[MIT](LICENSE). The bundled font, Instrument Sans, is under the [SIL Open Font License](assets/font/OFL.txt).

---

Made by [cha-afk](https://github.com/cha-afk)
