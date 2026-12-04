# Ezplorer

**English** | [한국어](README.ko.md)

A dual-pane file manager for Windows, written in Rust.
Its behaviour is modelled on [fman](https://github.com/mherrmann/fman) (MIT License) and
re-implemented from scratch in Rust, with a File Explorer–style folder tree.

Ezplorer was built with **CraftAnything**: fman's source was analysed and the application
was re-created in Rust with it.

## Features

- **Dual panes + folder tree**: both panes share an Explorer-style sidebar tree.
- **GoTo on Steroids (Ctrl+P)**: type a few letters of a folder name and jump straight to it,
  ranked from your visit history and common folders.
- **Command palette**: find and run any command by name.
- **Typing filter / quick search**: type in the list to filter or jump to items.
- **fman-style key-binding file** (JSON).
- **Browse archives like folders**: zip, 7z, rar, tar, cab and more; ZIP files can be edited in place.
- **FTP / FTPS / SFTP** remote sites; passwords are kept in Windows Credential Manager.
- Windows' own context menus, file operations, thumbnails and previews, and clipboard integration.
- **Portable mode**: with a `portable.txt` next to `ezplorer.exe`, settings are stored in its `data\` folder.

The detailed behaviour rules are described in [MECHANICS.md](MECHANICS.md).

## Building

Requires [Rust](https://rustup.rs/) with the MSVC toolchain.

```powershell
cargo build --release
# executable: target\release\ezplorer.exe
```

To build the portable releases (x64 / ARM64):

```powershell
rustup target add x86_64-pc-windows-msvc aarch64-pc-windows-msvc
.\build_portable.ps1            # both
.\build_portable.ps1 -Arch x64  # one only
```

## License

[MIT License](LICENSE)

This project is based on [fman](https://github.com/mherrmann/fman) by Michael Herrmann
(Copyright (c) 2026 Michael Herrmann, MIT License). The original copyright and permission
notice is included in [LICENSE](LICENSE).

Ezplorer is an independent project and is not affiliated with or endorsed by fman / fman.io.
