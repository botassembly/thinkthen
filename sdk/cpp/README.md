# ThinkThen for C++

The C++ package gives C++ programs ten functions that answer questions about text. Its guide is [docs/surfaces/cpp.md](../../docs/surfaces/cpp.md). The README published with the C++ package is that guide followed by the text below, written by `scripts/package_readme.py`.

---

## More examples

The [complete guide](https://github.com/botassembly/thinkthen/blob/main/docs/surfaces/cpp.md) is the tested reference for this SDK. [Recorded examples](https://thinkthen.dev/sdks/cpp/) show real backend answers.

## Build on Windows

Extract the Windows archives, `thinkthen-cpp-0.3.0-windows-x86_64.zip` and `thinkthen-c-0.3.0-windows-x86_64.zip`, into the same `thinkthen` folder. You need clang-cl and the Visual Studio C++ tools. Open Developer PowerShell for Visual Studio in the folder that holds `thinkthen` and `example.cpp`, then run:

```powershell
$flags = "/nologo", "/std:c++20", "/EHsc", "/MD", "/Ithinkthen\include"
$lib = "thinkthen\lib\thinkthen_ffi.lib"
clang-cl @flags example.cpp /Fe:example.exe /link $lib
$env:PATH = "$PWD\thinkthen\bin;$env:PATH"
.\example.exe
```

`thinkthen_ffi.lib` links the program. When it runs, Windows looks for `thinkthen_ffi.dll` on `PATH`, so the `$env:PATH` line adds `thinkthen\bin`; copying the DLL beside `example.exe` works too. Releases are tested with clang-cl.

## CMake

CMake projects use `find_package(ThinkThenCpp CONFIG REQUIRED)`, link `ThinkThen::Cpp`, and set `CMAKE_PREFIX_PATH` to the `thinkthen` folder. The client reads your key from `THINKTHEN_API_KEY`. [Configuration](https://thinkthen.dev/configuration/) shows how to get one.

## Compile and run on Linux or macOS

Save the first program as `example.cpp`, then run:

```sh
c++ -std=c++20 -Wall -Wextra -Werror \
    -Ithinkthen/include example.cpp \
    -Lthinkthen/lib -lthinkthen \
    -Wl,-rpath,"$PWD/thinkthen/lib" -o example
./example
```
