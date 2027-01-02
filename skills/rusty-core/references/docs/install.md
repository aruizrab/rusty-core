# Installing

```sh
curl -fsSL https://raw.githubusercontent.com/aruizrab/rusty-core/main/install.sh | sh
```

This installs the newest official [release](https://github.com/aruizrab/rusty-core/releases) for the user who runs it,
without root and without questions. It needs Linux on x86-64 or ARM64, curl or wget, `tar` and `gzip`. With wget, begin with
`wget -qO-` instead of `curl -fsSL`. The wget of plain BusyBox does not check who it talks to, so use curl there. You can [read the script](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/install.sh) first.

Run it again to update. Add `| sh -s -- --uninstall` instead of `| sh` to remove it.

| Option | Does |
|---|---|
| `--version v0.3.0` | Installs this version, also a release candidate or an older one |
| `--verify` | Stops if the [signature](#what-is-checked) cannot be checked |
| `--no-verify` | Does not check the signature, even if it could |
| `--no-path` | Leaves the startup file of your shell alone |
| `--uninstall` | Removes what the script installed |

## What it changes

| Where | What |
|---|---|
| `~/.local/share/rusty-core` | The unpacked release. `current` in it is the version in use, with example scenarios in `current/scenarios` |
| `~/.local/bin/rusty-core` | A link to the program |
| `~/.bashrc`, `~/.zshrc`, `~/.config/fish/conf.d/rusty-core.fish` or, for other shells, `~/.profile` | One line that adds `~/.local/bin` to your `PATH`, only if it is not there yet. If a login shell of bash does not read `~/.bashrc`, the file that it reads gets the line too. The script says so, and new terminals then find `rusty-core` |

Nothing else, and there are no settings to choose: a scenario or a configuration file says everything about a run.
Copy the example scenarios before you change them.

- **An update switches versions in one step**, after the download was checked and the program started. If anything breaks
  off before, the version that you had still works. Half a script does nothing.
- **Files that you added or changed** in the directory stay there after an update or a removal, and the script says where.
  It leaves directories that it did not make alone.
- **The line for the `PATH` stays** after a removal as long as other programs are in `~/.local/bin`.
- **Another `rusty-core`** in `~/.local/bin` is not replaced. The script stops and says so.
- **For [`run`](run.md) without the SCTP of the kernel**, the program needs a capability, which each update takes away again:
  `sudo setcap cap_net_raw+p "$(readlink -f ~/.local/bin/rusty-core)"`.

## In CI

The script asks nothing, and its status is not 0 if it fails. But a shell does not notice if the `curl` before the `|`
fails, so download the script first. Name a version, so that your runs stay the same. On GitHub Actions:

```yaml
- run: |
    curl -fsSL --retry 3 -o install.sh https://raw.githubusercontent.com/aruizrab/rusty-core/main/install.sh
    sh install.sh --version v0.3.0 --verify --no-path
    echo "$HOME/.local/bin" >>"$GITHUB_PATH"
  env:
    GH_TOKEN: ${{ github.token }}
```

## What is checked

Script and program come from the same GitHub repository, so ask what each check is worth:

| Check | When | Finds | Does not find |
|---|---|---|---|
| Checksum | Always | A damaged or incomplete download | A program that somebody replaced on the releases page, because they can replace the checksum there too |
| Signature | If the [GitHub CLI](https://cli.github.com) is there, recent enough and signed in to any account | A program that anything but our release workflow on the protected branch `main` built, whoever put it on the releases page | Bad code that got into `main`, or a harmful dependency |
| Version | Always | An older release under a new name | |

The script itself comes from `main`, where every change needs a pull request, and not from the releases page. So somebody
who can only publish a release cannot change what checks it. Somebody who can change `main`, or takes over the
maintainer's account, can change both. To depend on the script less, read it, or
[download and verify](../README.md#download-and-verify) by hand.

The script says at the end which of these it did. If `gh` is there but refuses the file, nothing is installed.

## Other systems

- **macOS and Windows:** there are [no programs yet](https://github.com/aruizrab/rusty-core/issues/242). On Windows, the script should work in a Linux
  distribution in WSL. The [container image](container.md) should run on both with Docker. We have tried neither.
- **Other processors**, such as 32-bit ARM and RISC-V: [build it from source](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/CONTRIBUTING.md#build-and-run). We have not tried that either.
- **ARM64 in the emulator QEMU:** set `QEMU_CPU=neoverse-n1`. With its default processor, QEMU (seen with 8.2.2 to 11.0.3) can crash
  when a recording ends, by [a fault of its own](https://github.com/aruizrab/rusty-core/issues/1080). Real ARM64 machines are not affected.
