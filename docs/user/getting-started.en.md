# Getting started with Termior 0.4

[简体中文](getting-started.md) · [Download v0.4.0](https://github.com/willmove/termior/releases/tag/v0.4.0) · [Latest release](https://github.com/willmove/termior/releases/latest)

## Choose a download

Expand **Assets** on the GitHub release page. For example, a Mac with an Apple chip takes `termior-0.4.0-macos-aarch64.dmg`. Files with `sources` in their names and GitHub's Source code archives are for rebuilding or inspecting the software.

| System | Where to check | Look for | Formats |
| --- | --- | --- | --- |
| Windows 10 22H2 or newer | Settings → System → About → System type says x64-based processor | `windows-x86_64` | `-setup.exe` or portable `.zip` |
| Windows 11 on ARM | System type says ARM-based processor | `windows-aarch64` | `-setup.exe` or portable `.zip` |
| macOS 13 or newer | Apple menu → About This Mac shows an Apple chip | `macos-aarch64` | `.dmg` or `.tar.gz` |
| macOS 13 or newer | About This Mac shows an Intel processor | `macos-x86_64` | `.dmg` or `.tar.gz` |
| Linux | `uname -m` prints `x86_64` | `linux-x86_64` | `.deb`, `.rpm`, `.AppImage` or `.tar.gz` |
| Linux | `uname -m` prints `aarch64` | `linux-aarch64` | Same as above |

Linux needs glibc 2.31 or newer, an X11 or Wayland desktop and a working graphics driver. Check the libc version with `getconf GNU_LIBC_VERSION`. The AppImage bundles shared libraries and still uses the host's glibc and graphics driver. No prebuilt packages are available for 32-bit or musl-only systems.

## Verify the download

Download the matching `.sha256` file into the same directory. Run the relevant command there, substituting your file name. A checksum verifies that the bytes match the published digest. Get both files from the project's GitHub release page. If verification fails, stop, check the version and architecture, and download again.

**Windows, PowerShell 7**

```powershell
$file = 'termior-0.4.0-windows-x86_64-setup.exe'
$expected = ((Get-Content -LiteralPath "$file.sha256" -Raw) -split '\s+')[0]
if ((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -ne $expected) {
    throw 'SHA-256 mismatch'
}
'Checksum verified'
```

**macOS**

```sh
shasum -a 256 -c termior-0.4.0-macos-aarch64.dmg.sha256
```

**Linux**

```sh
sha256sum -c termior-0.4.0-linux-x86_64.deb.sha256
```

## Install and start

- **Windows** — Run the installer or extract the entire ZIP to a new folder and start `termior.exe`. The installer is unsigned, so Windows may warn about an unknown publisher. On a Windows ARM device running the older x64 build, download the ARM64 installer manually to switch.
- **macOS** — Open the DMG and drag `Termior.app` into Applications. For the tarball, extract it first. If macOS blocks the app, verify the source and checksum and follow [Apple's guidance](https://support.apple.com/en-us/102445). Stop if macOS reports damage or malware.
- **Linux** — Choose one method below. After a package installation, use the desktop launcher or run `termior --workspace "$PWD"`.

| Environment | Command in the download directory |
| --- | --- |
| Debian or Ubuntu | `sudo apt install ./termior-0.4.0-linux-x86_64.deb` |
| Fedora and other DNF systems | `sudo dnf install ./termior-0.4.0-linux-x86_64.rpm` |
| openSUSE | `sudo zypper install ./termior-0.4.0-linux-x86_64.rpm` |
| AppImage | `chmod +x termior-0.4.0-linux-x86_64.AppImage && ./termior-0.4.0-linux-x86_64.AppImage` |
| tar.gz | `tar -xzf termior-0.4.0-linux-x86_64.tar.gz && ./termior-0.4.0-linux-x86_64/bin/termior` |

On ARM64, replace every `x86_64` above with `aarch64`. If the package manager reports missing dependencies, try the AppImage. Without FUSE, run `./termior-0.4.0-linux-x86_64.AppImage --appimage-extract` and then `./squashfs-root/AppRun`.
The tarball uses system libraries. If startup reports a missing `libxkbcommon-x11.so.0` on Debian or Ubuntu, run `sudo apt install libxkbcommon-x11-0` or install the DEB so the package manager resolves the dependencies.

## Try the workspace

1. **Open a project.** Choose Open Folder. The file tree and Git sidebar follow the active tab's project. Changing directories in the shell leaves the project root in place. Windows users can open `\\wsl.localhost\Distro\home\user\project` for a terminal in that distribution. The editor, Git and local agent access the folder through Windows.
2. **Split the view.** Ctrl+D splits to the right, Ctrl+Shift+D splits down and Ctrl+W closes the active pane. On macOS use Cmd for these shortcuts. Right-click a file to open it on the right. Termior can restore mixed terminal and editor layouts after a restart. Save files and finish running commands before quitting.
3. **Find output.** Use Ctrl/Cmd+F to search scrollback and Esc to return to your position. With shell integration enabled, right-click the terminal and open **Command history**. Check the exit code and retained output. Choose **Insert without running** to inspect the command before pressing Enter.
4. **Optionally connect a model.** The terminal and editor work without an API key. In **Settings → Models**, choose a provider and model, save a key if required and test the connection. Before using **Fix and retest**, check the output for sensitive data and confirm the model, project and approval mode. Review proposed changes one hunk at a time. See the Chinese guides to [agents](agent-runtime.md) and [SSH and SFTP](ssh.md).

## Upgrade from an earlier version

Save files, finish terminal tasks and quit the old version before replacing it. To keep a rollback option, back up your projects and application data. Preferences live in `Termior-settings.json`. Keys stay in the OS credential store.

| System | Default data directory |
| --- | --- |
| Windows | `%APPDATA%\app.termior.Termior` |
| macOS | `~/Library/Application Support/app.termior.Termior` |
| Linux | `$XDG_DATA_HOME/app.termior.Termior`, normally `~/.local/share/app.termior.Termior` |

**Settings → About → Check for updates** looks for a newer stable release and downloads the Windows installer, macOS DMG or Linux DEB matching the running application's architecture. You confirm installation. On Linux without a graphical package installer such as GNOME Software, Termior reveals the verified DEB in the file manager; install it from a terminal with `sudo apt install <installer path>`. For RPM, AppImage and portable copies, download and verify the same format from Releases and repeat the installation steps. You can disable automatic downloads in About. Check your language, shortcuts, projects and terminal preferences before removing backups.


## Commands and layouts

- Open the command palette with **Ctrl+Shift+P** (**⌘⇧P** on macOS) or the title bar search icon. Search commands, open tabs, recent projects, and detected local URLs. Navigate with the arrow keys and Enter. Escape returns to your pane.
- Run `termior "directory/example file.py:12:4"` to open an existing file at a one-based line and column. Literal filenames take precedence.
- Search for “Split right” or “Split down” in a local terminal or editor tab to add a terminal, editor, or file. Open a Markdown preview or working tree diff beside a saved file. Save a tab layout under a unique name, then reopen it in a new tab. Layouts retain paths and pane geometry. Save your work separately. Private and remote sessions are excluded.
- Use your system browser for web pages. Static previews support PNG, JPEG, WebP and GIF within 16 MiB, 8192 pixels per side and 16 million pixels total.
- For optional Python symbols and diagnostics, point `TERMIOR_PYLSP` at a trusted absolute path to pylsp with Pyflakes before launching Termior. Run the Python command from the palette in a trusted project. This sends the current document including unsaved changes to the local process, up to 1 MiB.
