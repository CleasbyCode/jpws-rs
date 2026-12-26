# jpws-rs

`jpws-rs` is an experimental Linux port of [jpws](../README.md). It creates a new progressive JPEG containing a PowerShell script. The same file can display as an image and run as a script.

![Rainbow Dragon demo](https://github.com/CleasbyCode/jpws-rs/blob/main/demo_image/rainbow_dragon_text_sine_powershell.jpg)

“Rainbow Dragon” by [Duncan Crombie](https://x.com/theartofweb). Original `text-sine.ps1` by [Darren Shaw](https://x.com/gierrofo).

## Security

**Treat the output as executable code.** The encoder screens the script without running it. JPEG validation cannot verify authorship, integrity or safety. Running a polyglot gives its code your privileges. The script remains readable in plaintext, so keep secrets and personal information out of it.

Verify the source and compare the entire file with a trusted original before unblocking or running it. Inspect the code and comment boundaries because changes elsewhere can expose additional commands. Leave unverified files blocked and do not run them.

For automation, use an unprivileged account in a private working directory. Restrict input paths, isolate decoding from sensitive data and limit CPU, memory, runtime and concurrency. Symlink checks still allow absolute paths and `..` components.

## Build on Linux

Keep the full repository layout. The C resize shim includes a header from the sibling `src` tree, so copying only `rust_port` leaves a required dependency behind.

```text
jpws/
├── src/stb_image/include/stb_image_resize2.h
└── rust_port/
    ├── Cargo.toml
    ├── Cargo.lock
    └── src/
```

Use current stable Rust and Cargo. The source uses the 2024 edition and [let chains stabilised in Rust 1.88](https://blog.rust-lang.org/2025/06/26/Rust-1.88.0/). That gives a lower bound of Rust 1.88. The manifest does not declare a minimum version, and the oldest working toolchain has not been tested.

Install a C compiler, linker and development files for TurboJPEG and libjpeg. On Debian or Ubuntu, use the following command.

```sh
sudo apt install build-essential libturbojpeg0-dev libjpeg-dev
```

If you need Rust, follow the [official rustup instructions](https://www.rust-lang.org/tools/install). The shell installer uses `curl` (`sudo apt install curl`). After a default installation, open a new terminal or run `. "$HOME/.cargo/env"` in the current shell.

Start at the repository root. Cargo needs access to the locked crates on the first build unless they are already cached.

```sh
cd rust_port
rustc --version
cargo --version
cargo build --release --locked
./target/release/jpws-rs --info
```

The remaining examples assume the current directory is `rust_port` and Cargo uses its default target directory. To install the release binary on PATH, run `sudo install -m 0755 target/release/jpws-rs /usr/local/bin/jpws-rs`.

### Build settings

[`src/build.rs`](src/build.rs) compiles both C shims through the `cc` crate. These environment variables affect the C compilation only.

| Build setting | Effect |
| --- | --- |
| Default | Optimisation level 3 without requesting host-specific instructions |
| `JPWS_OPT_SIZE=1` | Requests level `s` (typically `-Os`) for both shims |
| `JPWS_NATIVE=1` | Requests `-march=native` where supported and enables the resizer's FMA path if the compiler probe reports `__FMA__` |

For example, run `JPWS_OPT_SIZE=1 cargo build --release --locked`. Rust optimisation is controlled separately by Cargo's release profile. Native instructions can limit portability, and FMA rounding can change resized pixels, selected dimensions and runtime.

## Usage

```text
jpws-rs [-alt] <cover_image> <pwsh_script>
jpws-rs --info
```

Use the bundled parity fixture for a first run. PowerShell is unnecessary for encoding.

```sh
./target/release/jpws-rs src/pwsh_scripts/G9RVg_rWEAAZXrk.jpeg src/pwsh_scripts/text_sine2.ps1
```

The encoder leaves both inputs untouched and reports a new `jpws_<random-suffix>.jpg` in the current directory. It requests mode `0600`, subject to the process umask. Use a private directory. Where supported, the encoder stages the file anonymously with `O_TMPFILE`. The hidden `.jpws_tmp_*` fallback checks inode identity before and after publication. Neither path replaces an existing file.

The encoder syncs the file before publication and the directory afterwards. It tolerates `EINVAL` and `EOPNOTSUPP` for unsupported directory sync. Other directory sync failures and staging cleanup errors can leave a published file even when the command reports an error.

https://github.com/user-attachments/assets/f5b87dbf-885e-4cb5-a70c-5879c82f7e20

### Input and output limits

| Item | Requirement |
| --- | --- |
| Cover | `.jpg`, `.jpeg` or `.jfif`, 134–5,242,880 bytes |
| Image | YCbCr or grayscale, 400–8,192 pixels per axis, at most 25,000,000 pixels |
| Script | UTF-8 `.ps1`, 10–9,812 bytes after stripping a leading UTF-8 BOM (up to 9,815 bytes with BOM) |
| Paths | Regular files, case-insensitive extensions, no symlinks in any component |
| Output | At most 5 MiB (5,242,880 bytes) including the profile |

Quote paths containing spaces. The full path must be valid UTF-8 and free of control characters, Unicode line and paragraph separators and bidirectional formatting controls. Scripts with NUL bytes, malformed UTF-8 or UTF-16/UTF-32 BOMs are rejected.

The JPEG header and `cls;` precede your code. Lexical checks reject recognised leading `using namespace`, `using module`, `using assembly`, `using command` and script-level attributes. A bare leading `param(...)` produces a warning when detected because parameter binding is unreliable here. Read arguments from `$args` or put parameter blocks inside functions. See [PowerShell compatibility](../README.md#powershell-compatibility) for limitations, including module classes and enumerations.

## How it works

The encoder rebuilds every cover, applies EXIF orientation and removes source metadata. It can accept an input containing `#>` because the premature delimiter check applies to candidate images. An initial coefficient transform can retain subsampling or grayscale. At 1 MiB or more of compressed scan data the encoder skips that transform. Pixel recompression uses progressive 4:4:4.

The [file layout](../README.md#file-layout) uses a PowerShell block comment starting at byte offset 16, an APP2/ICC segment containing the script and a second comment that closes inside the last ten compressed bytes before EOI. The patch changes actual image data and may cause decoder warnings.

During [candidate selection](../README.md#cover-processing), the encoder screens patched JPEG coefficients, preferring a warning-free result. It keeps the first recoverable candidate in search order and may continue recompressing or resizing to find a clean result. It then decodes the complete assembled file into pixels. Fatal final errors prevent saving. Recoverable final warnings allow publication with a note.

### Processing controls

- `JPWS_MAX_PIXEL_WORK` defaults to 2,000,000,000 pixel operations. The [work budget](../README.md#processing-budget) includes candidate inspection and excludes the final full decode. Exceeding it stops the search without saving. Set it to `0` to disable the limit.
- `JPWS_STATS=1` prints a summary on standard error once the JPEG pipeline has run. Earlier validation failures can omit it. `first_fallback` counts from zero, including rejected candidates, or reads `none`. Progress shows the current attempt, which can differ from the saved result.

## Sharing and running

In past X/Twitter tests, some uploads retained the opening comment and first profile while losing later metadata or changing the final scan. Processing can change. Expanding a post can help avoid a preview but cannot establish that you received the original. Obtain the original-size variant where available and compare the download with your trusted local file.

If the final comment changed, `-alt` selects a different tail layout. If neither layout survives, change the cover or its compression. Identical inputs, settings and builds normally produce the same bytes with a new random filename. Local decoding cannot predict platform behaviour.

Follow the [download, verification and execution instructions](../README.md#downloading-and-running-an-embedded-script) for Linux or Windows. Use PowerShell 7.2 or newer for those examples. On Windows, `pwsh -File` requires a `.ps1` filename in those versions. Follow local execution policy.

In Linux tests with PowerShell 7.5.4, bytes 0–15 before the comment caused one non-terminating `CommandNotFoundException` before `cls;` ran. The error remained on standard error and in `$Error`. Other hosts may behave differently. Investigate unexpected commands or additional errors.

https://github.com/user-attachments/assets/2e49ea69-7e33-4b43-bcba-cb0a9678a4f7

## Tests and parity

Run Rust tests from `rust_port`.

```sh
cargo test --locked
```

The parity scripts also need the [C++ build dependencies](../README.md#build-on-linux), Bash, Python 3, Pillow and standard comparison utilities (`diff` and `cmp`). On Debian or Ubuntu, install `python3-pil` and `diffutils` if needed. Use matching default builds on the same machine.

```sh
unset JPWS_NATIVE JPWS_OPT_SIZE
bash ../src/compile_jpws.sh
cargo build --release --locked
export JPWS_CPP_BIN="$PWD/../src/jpws"
export JPWS_RUST_BIN="$PWD/target/release/jpws-rs"
bash src/pwsh_scripts/parity_smoke.sh
bash src/pwsh_scripts/golden_parity.sh
```

The smoke test compares normalised `--info` text, excluding build and usage sections. The golden suite compares output bytes for successful fixtures and checks exit codes and diagnostics for rejected inputs. Matching bytes are a parity goal for equivalent builds. Different platforms, libraries and compiler settings can affect results. These tests run locally without uploading anything.

## Third-party libraries

- Hand-written Rust bindings call [libjpeg-turbo](https://github.com/libjpeg-turbo/libjpeg-turbo/blob/main/LICENSE.md). [`warning_check.c`](src/cshim/warning_check.c) uses libjpeg for coefficient inspection and full decoding.
- [`stb_resize.c`](src/cshim/stb_resize.c) includes the shared [stb_image_resize2 v2.50 header](../src/stb_image/include/stb_image_resize2.h). See the [bundled licence](../src/stb_image/LICENSE.md).
- [`libc`](https://crates.io/crates/libc) supplies system calls and C types. [`cc`](https://crates.io/crates/cc) builds the C shims.

This software is based in part on the work of the Independent JPEG Group.
