# Odoo Language Server

This repository contains a language server for the Odoo framework that will provide autocompletion, file validation, hover requests, go to definition, and more. This language server is made available for your favorite IDE with the different extensions of this repository.
Actually only vscode is available, but others will come later.
To learn more about language servers, read https://microsoft.github.io/language-server-protocol/
Please consult the readme of each directory to learn more about each project.

## Table of Contents

- [Install this build](#install-this-build)
- [List of projects](#list-of-projects)
- [State of the project](#state-of-the-project)
- [Wiki](#wiki)
- [Contributing](#contributing)
- [License](#license)

## Install this build

This repository is a fork of [odoo/odoo-ls](https://github.com/odoo/odoo-ls) with more checks and fixes, listed in the [changelog](changelog.md).
Its builds are on the [releases page](https://github.com/TesaLazarenko/odoo-ls/releases):

| System | Processor | File |
| --- | --- | --- |
| Linux, glibc 2.35 or newer (Ubuntu 22.04, Debian 12) | Intel, AMD | `odoo-ls-linux-x86_64.tar.gz` |
| Linux, glibc 2.35 or newer | ARM 64-bit | `odoo-ls-linux-aarch64.tar.gz` |
| Windows | Intel, AMD | `odoo-ls-windows-x86_64.zip` |
| Windows 11 | ARM 64-bit | `odoo-ls-windows-aarch64.zip` |

Each archive has the server and the folders `typeshed` and `additional_stubs`. Keep them next to the server: without them it finds almost no errors.

### 1. Download

The commands put the newest build into the folder `.odools` of your home directory. Run them again to update, with the editor closed.

Linux:

```sh
mkdir -p ~/.odools
curl -fL "https://github.com/TesaLazarenko/odoo-ls/releases/latest/download/odoo-ls-linux-$(uname -m).tar.gz" | tar -xz -C ~/.odools
cat ~/.odools/VERSION
```

Windows (PowerShell):

```powershell
$arch = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "aarch64" } else { "x86_64" }
Invoke-WebRequest "https://github.com/TesaLazarenko/odoo-ls/releases/latest/download/odoo-ls-windows-$arch.zip" -OutFile "$env:TEMP\odoo-ls.zip"
Expand-Archive -Force "$env:TEMP\odoo-ls.zip" "$HOME\.odools"
Get-Content "$HOME\.odools\VERSION"
```

The Windows builds are not signed, so Windows may ask before the first start. `SHA256SUMS` on the releases page has the checksums.
The file `VERSION` names the build. `odoo_ls_server --version` prints the number of the original project.

### 2. Describe the project

Put a file `odools.toml` into the root of your project:

```toml
[[config]]
name = "default"
odoo_path = "/path/to/odoo"
addons_paths = ["${workspaceFolder}/addons"]
python_path = "/path/to/venv/bin/python"
```

On Windows write the paths with `/`, as in `C:/odoo`. All the keys are in the [wiki](https://github.com/odoo/odoo-ls/wiki/3.-Configuration-files).

### 3. Connect the editor

- **PyCharm**: install the [Odoo plugin](https://github.com/odoo/odoo-pycharm). It starts the server from `.odools` in your home directory; another folder can be chosen in Settings → Tools → Odoo. A plugin newer than the server puts its own server there: repeat step 1 after an update of the plugin.
- **Neovim**: install [odoo-neovim](https://github.com/odoo/odoo-neovim) and give it the path: `opts = { cmd = { vim.fn.expand("~/.odools/odoo_ls_server") } }`.
- **VS Code**: the [Odoo extension](https://marketplace.visualstudio.com/items?itemName=Odoo.odoo) has no setting for another server. Close VS Code and copy everything from `.odools` into the folder of the extension, `~/.vscode/extensions/odoo.odoo-<version>`. Repeat it after an update of the extension.

### Without an editor

The server can check a project from the command line and write its reports to a JSON file:

```sh
~/.odools/odoo_ls_server --parse --config-path odools.toml -t "$PWD" -o odools.json
```

## List of projects

### Language Server

A generic language server that can be used to provide common IDE features to your IDE as well as a command line tool.
It can provide autocompletion, hovering, go to definition, diagnostics, document symbols, etc...

### VsCode Extension

An extension that will bundle the Odoo Language Server and give needed settings and some UI improvements to your vscode.
The VsCode extension can be found here: https://github.com/odoo/odoo-vscode

### PyCharm plugin

That plugin integrates OdooLS to PyCharm. You can find it here: https://github.com/odoo/odoo-pycharm

### Vim extension

An integration of OdooLS is available for neovim. Check it out here: https://github.com/odoo/odoo-neovim

### Zed extension

A light integration of OdooLS is available for Zed. Check it out here: https://github.com/odoo/odoo-zed

## State of the project

We release this project in two versions: release and pre-release (also called beta).
An even minor version number indicates a release version, while an odd minor version number indicates a pre-release version. For example, 1.4.x is a release version, while 1.5.x is the next pre-release version that will lead to the future 1.6.0 release.
Pre-release versions are more likely to crash or include incomplete or inconsistent features, but they give you early access to upcoming features.
You can switch between both in your IDE, as both versions are published.
In VS Code, you can switch using the corresponding button in the Extensions tab (`Switch to Release` or `Switch to Pre-Release`).
In PyCharm, you have to subscribe to the Beta extension channel.

## Wiki

If you need help to build/install/setup OdooLS, do not forget to check our wiki: https://github.com/odoo/odoo-ls/wiki
If you can't find your answer there, feel free to open an issue or a discussion !

## Branches description

`master` contains all new merged content
`alpha` contains all features that are freezed for the next beta version and tested internally
`beta` contains the latest pre-released public version (downloadable packages, available on marketplace that supports pre-release tags)
`release` contains the latest released public version (downloadable packages, available on marketplace)

## Contributing

Do not hesitate to create [issues](https://github.com/odoo/odoo-ls/issues) or to open a [discussion](https://github.com/odoo/odoo-ls/discussions) would you have any problem or remark about the projects. Do not hesitate to browse the [wiki](https://github.com/odoo/odoo-ls/wiki) too.

## License

All the projects of this repository is licensed under the LGPLv3 license. You can consult the LICENSE file to get more information about it.
