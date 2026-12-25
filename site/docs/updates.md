# Updates, privacy and security

wingspan has no telemetry. It contacts one address, to see whether a newer version is out, and it installs an update only when you click.

## What it contacts

- **Where:** `https://github.com/isarns/wingspan/releases/latest`, and nothing else until you ask for an update. GitHub answers with a redirect that names the latest release; wingspan reads it and does not follow it. Pre-releases are never offered.
- **When:** 30 seconds after wingspan starts and then once a day while it runs. And whenever you pick **Check now**.
- **What it sends:** an ordinary HTTPS request with the user agent `wingspan/<version>`. No cookies, and nothing about you or your PC. GitHub sees the request as it sees any web request. Windows' proxy settings apply.

**Turn it off:** turn off **Check for updates** in the tray panel, untick **Updates** ▸ **Check automatically** in the menu, or set `check_for_updates = false` in the [settings file](settings.md#the-settings-file). **Check now** still works.

## When a newer version is out

You get one notification, `wingspan vX.Y.Z is available`, a green dot on the tray icon, and an **Update to X.Y.Z** button in the panel and the menu. Nothing is downloaded yet.

When you click it:

1. wingspan downloads that release's `wingspan.exe.minisig` and `wingspan.exe` into memory, from GitHub (which hands downloads on to `*.githubusercontent.com`; no other host is followed).
2. It checks that the [minisign](https://jedisct1.github.io/minisign/) signature was made with the project's key, which is built into wingspan from [`keys/release.pub`](https://github.com/isarns/wingspan/blob/main/keys/release.pub), and that the signed comment names exactly that version and file.
3. A download that fails any check is refused: nothing is installed, and a notification says why.
4. It swaps the exe in its folder, keeping the old one as `wingspan.old.exe`, and starts the new one. Once that runs, the old one shows every window, as **Quit** does, and exits.

If the new version ends before its start is done, or is not ready within a minute, the old one is put back and started again. If the new version never says it runs, the old one goes back in its place and carries on. Either way a notification says so.

wingspan must be able to write to the folder it runs from (with **Start at login** on, that is `%LOCALAPPDATA%\wingspan`), and it does not update itself while it runs as administrator.

## Check a download yourself

Each release holds `wingspan.exe`, `wingspan.exe.minisig` and `wingspan.exe.sha256`.

**Is it whole?** Compare the output of this with `wingspan.exe.sha256`:

```sh
certutil -hashfile wingspan.exe SHA256
```

**Is it genuine?** Verify the signature with [minisign](https://jedisct1.github.io/minisign/) and the project's key:

```sh
minisign -V -H -P RWRXrcjtEkUWP+HO4is2wDMK5ucsXqZVbu7SjSC6T5tzlHUqLocsVViZ -m wingspan.exe -x wingspan.exe.minisig
```

## Verify build provenance

The signature says the project made the file. The attestation says how: GitHub records that [`.github/workflows/release.yml`](https://github.com/isarns/wingspan/blob/main/.github/workflows/release.yml) in this repository built it, and from which commit. Check it with the [GitHub CLI](https://cli.github.com), after `gh auth login`:

```sh
gh attestation verify wingspan.exe --repo isarns/wingspan --signer-workflow isarns/wingspan/.github/workflows/release.yml
```

GitHub makes these only for public repositories, so the pre-releases up to `v0.1.0-rc.9`, made while this one was private, have none. For those, check the signature above.

## If something goes wrong

- **The power goes off in the middle of an update:** you may find `wingspan.old.exe` next to `wingspan.exe`. You need not do anything: the next start deletes it. If `wingspan.exe` is missing, start `wingspan.old.exe` once; it renames itself back.
- **The project's signing key is lost:** new releases would be signed with a new key, and the versions you have would refuse them (`It is not signed with wingspan's key.`). You would download the new version by hand.
- **The key leaks:** the versions you have would still trust it, so install the new version by hand as soon as it is announced.
- **Check now says `No wingspan releases found.`:** GitHub shows no release.

## What stays on your PC

| File | What it holds |
|---|---|
| `%APPDATA%\wingspan\settings.ini` | Your settings. |
| `%LOCALAPPDATA%\wingspan\cloaked.txt` | Which windows are hidden right now, so none is ever lost. |
| `%TEMP%\wingspan.log` | What wingspan did since it started. It names programs, screens and window positions, and file paths with your Windows user name in them, but never a window's title or what you type. |

Found a security problem? See the [security policy](https://github.com/isarns/wingspan/blob/main/SECURITY.md).
