# C / C++

C and C++: highlighting, and clangd with errors, completion, navigation, refactoring and formatting.

## Files

- **C**: `*.c`.
- **C++**: `*.cpp`, `*.cc`, `*.cxx`, `*.c++`, `*.hpp`, `*.hh`, `*.hxx`, `*.h++`, `*.h`, `*.ipp`, `*.inl`, `*.tpp`, `*.txx`, `*.ixx`, `*.cppm`.

Headers (`*.h`) use the C++ grammar so both C and C++ headers highlight cleanly.

## Language server

Flux starts `clangd` when a C or C++ file opens. If `clangd` is already installed (for example, via
Xcode Command Line Tools or Homebrew), Flux uses it; otherwise Flux installs the latest release from
GitHub into `~/Library/Application Support/flux/servers` (Settings → Language Servers shows where it
comes from, and lets you install, update or remove it).

### Project flags (`compile_commands.json`)

To resolve `#include` paths, preprocessor defines and the C/C++ standard accurately, `clangd` reads
a `compile_commands.json` file in the project root (or in a `build/` folder). That file lists the
compiler flags used for each source file.

With CMake, generate it once when configuring the build:

```sh
cmake -B build -DCMAKE_EXPORT_COMPILE_COMMANDS=ON
```

Without `compile_commands.json`, `clangd` still works using default compiler flags.

`clangd` keeps its index of such a project in `.cache/clangd`. Git ignores it: the folder has a
`.gitignore` of its own.

## Highlighting

- C grammar and base highlighting query: [tree-sitter-c](https://github.com/tree-sitter/tree-sitter-c) v0.24.2, MIT — `licenses/tree-sitter-c.txt`.
- C++ grammar and base highlighting query: [tree-sitter-cpp](https://github.com/tree-sitter/tree-sitter-cpp) v0.23.4, MIT — `licenses/tree-sitter-cpp.txt`.
