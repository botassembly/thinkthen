# ThinkThen for Go

The Go module gives Go programs ten functions that answer questions about text. Its guide is [docs/surfaces/go.md](../../docs/surfaces/go.md). The README published with the module is that guide followed by the text below, written by `scripts/package_readme.py`.

## More examples

The [complete guide](https://github.com/botassembly/thinkthen/blob/main/docs/surfaces/go.md) is the tested reference for this SDK. [Recorded examples](https://thinkthen.dev/sdks/go/) show real backend answers.

## Build on Windows

cgo on Windows needs a 64-bit gcc, such as MinGW-w64, on `PATH`; it can't use the Visual Studio compiler. Save the program above as `main.go` in a new folder, then run this in PowerShell in that folder:

```powershell
$env:CGO_ENABLED = "1"
go mod init example
go get github.com/botassembly/thinkthen/sdk/go/thinkthen@v0.3.0
go build -o example.exe .
.\example.exe
```

The module carries its own engine, so there is no library to install or add to `PATH`.

## Link an installed C library instead

On Linux or macOS, extract the matching [C archive](https://github.com/botassembly/thinkthen/releases/latest) into `thinkthen` and install pkg-config. Save the example as `main.go` in your Go module, then run:

```sh
export PKG_CONFIG_PATH="$PWD/thinkthen/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
case "$(uname -s)" in
    Linux) export LD_LIBRARY_PATH="$PWD/thinkthen/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" ;;
    Darwin) export DYLD_LIBRARY_PATH="$PWD/thinkthen/lib${DYLD_LIBRARY_PATH:+:$DYLD_LIBRARY_PATH}" ;;
esac
go build -tags thinkthen_system -o example .
./example
```

The `thinkthen_system` tag links the installed library through pkg-config, and the program finds it on the library path when it runs. Windows does not support this tag.
