# ThinkThen for C

The C package gives C programs ten functions that answer questions about text. Its guide is [docs/surfaces/c.md](../../docs/surfaces/c.md). The README published with the C package is that guide followed by the text below, written by `scripts/package_readme.py`.

## More examples

The [complete guide](https://github.com/botassembly/thinkthen/blob/main/docs/surfaces/c.md) is the tested reference for this SDK. [Recorded examples](https://thinkthen.dev/sdks/c/) show real backend answers.

## Build on Windows

Extract the C archive for Windows, `thinkthen-c-0.3.0-windows-x86_64.zip`, into `thinkthen`. You need clang-cl and the Visual Studio C++ tools, and no pkg-config. Open Developer PowerShell for Visual Studio in the folder that holds `thinkthen` and `example.c`, then run:

```powershell
$flags = "/nologo", "/std:c11", "/MD", "/Ithinkthen\include"
$lib = "thinkthen\lib\thinkthen_ffi.lib"
clang-cl @flags example.c /Fe:example.exe /link $lib
$env:PATH = "$PWD\thinkthen\bin;$env:PATH"
.\example.exe
```

`thinkthen_ffi.lib` links the program. When it runs, Windows looks for `thinkthen_ffi.dll` on `PATH`, so the `$env:PATH` line adds `thinkthen\bin`; copying the DLL beside `example.exe` works too. Releases are tested with clang-cl.

## Compile and run on Linux or macOS

Save the first program as `example.c`, then run:

```sh
export PKG_CONFIG_PATH="$PWD/thinkthen/lib/pkgconfig"
cc -std=c11 -Wall -Wextra -Werror example.c -o example \
    $(pkg-config --cflags --libs thinkthen-c) \
    -Wl,-rpath,"$PWD/thinkthen/lib"
./example
```
