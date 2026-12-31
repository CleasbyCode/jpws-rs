# jpws-rs

`jpws-rs` is an experimental Rust port of [jpws](../README.md), a Linux command-line tool that embeds a PowerShell script in a JPEG image. The resulting file is both an image and an executable script. If you share it on X-Twitter, check the downloaded copy for changes before using it.

![Rainbow Dragon demo](https://github.com/CleasbyCode/jpws/blob/main/demo_image/rainbow_dragon_text_sine_powershell.jpg)

“Rainbow Dragon” image by [Duncan Crombie](https://x.com/theartofweb). Original `text-sine.ps1` script by [Darren Shaw](https://x.com/gierrofo).

```sh
pwsh -File demo_image/rainbow_dragon_text_sine_powershell.jpg -Music
```

See also the [C++ original](https://github.com/CleasbyCode/jpws) and the [web edition](https://cleasbycode.co.uk/jpws/app/).

## Security notice

- **Treat polyglots as executable files.** The encoder checks the JPEG and screens the script without running it. It cannot authenticate the file or determine whether the code is safe. Running it grants the code your privileges.
- **Verify the entire file before unblocking or running it.** Check its source, compare it with a trusted copy and inspect the script and comment boundaries. Changes outside the script can expose additional code. If you cannot establish trust, leave it blocked and do not run it.
- **The script is public to anyone who receives the image.** Its bytes are stored in plaintext after removal of a leading UTF-8 BOM. Keep secrets and personal data out of the script.
- For automated use, isolate decoding from sensitive data. Run as an unprivileged account in a private directory, restrict input paths and limit CPU, memory, runtime and concurrency. Rejecting symlinks still allows absolute paths and `..` components.

## Build on Linux

- Current stable Rust and Cargo. The source uses the 2024 edition and [let chains, stabilised in Rust 1.88](https://blog.rust-lang.org/2025/06/26/Rust-1.88.0/), so 1.88 is the lower bound. The oldest working toolchain has not been tested.
- A C compiler and linker for the two small C shims.
- TurboJPEG and libjpeg development packages.
- Encoding requires no PowerShell installation. The runtime examples use PowerShell 7.2 or newer.

If you need Rust, follow the [official rustup instructions](https://www.rust-lang.org/tools/install). On Debian or Ubuntu, start at the repository root.

```sh
sudo apt update
sudo apt install git gcc libc6-dev curl libturbojpeg0-dev libjpeg-dev

curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source "$HOME/.cargo/env"

git clone https://github.com/CleasbyCode/jpws-rs.git
cd jpws-rs

cargo build --release --locked
sudo cp target/release/jpws-rs /usr/bin
```

Cargo downloads the locked crates on the first build unless they are already cached. 

### Optional build settings

[`src/build.rs`](src/build.rs) reads these settings and applies them to the C shims only. Cargo's release profile controls Rust optimisation separately.

- `JPWS_NATIVE=1 cargo build --release --locked` adds `-march=native` and enables fused multiply-add (FMA) in the resizer when the compiler defines `__FMA__`. The binary may require host-specific CPU features. Rounding differences can change the selected dimensions, bytes and runtime. Benchmark your workloads before enabling it.
- `JPWS_OPT_SIZE=1 cargo build --release --locked` selects `-Os` in place of `-O3`. One Rust 1.97.1 Linux build shrank from 585,400 to 536,728 bytes (about 8%). Savings vary by toolchain and platform.

## Usage

```text
$ jpws-rs

Usage: jpws-rs [-alt] <cover_image> <pwsh_script>
       jpws-rs --info
```

With your cover saved as `cover.jpg` in the project root, run the following.

```sh
jpws-rs cover.jpg src/pwsh_scripts/text_sine.ps1
```

The output is a new `jpws_<random-suffix>.jpg` in the current working directory. Input files are not overwritten. Output files are created with owner-only read/write permissions (`0600`), subject to the process umask.

Use a trusted, private output directory. Where supported, `jpws-rs` stages the file anonymously with `O_TMPFILE` and publishes it through a descriptor link. Otherwise it uses a hidden `.jpws_tmp_*` file and checks inode identity before and after publication. Neither path replaces existing files.

The encoder calls `fsync` on the file before publication and on the directory afterwards. It tolerates `EINVAL` and `EOPNOTSUPP` for unsupported directory sync. Other directory sync errors, post-publication verification errors, failed staging cleanup, and standard output write failures after publication can leave a published file on disk even when the command exits with status `1`; in each case standard error names the published file.

`jpws-rs` exits with status `0` on success (including `--info`) and status `1` on any error — including invalid arguments, rejected inputs, processing or publication failures, and standard output write failures (such as a full destination or closed pipe).

A recompression attempt can look like this.

```text
Image Status: Recompress

Chroma Subsampling [4:4:4] Mode: Fast

Quality: 90%

Dimensions: 900x604
```

Progress shows the current attempt, which may differ from the saved fallback. `Resize` indicates reduced dimensions. Interactive updates are throttled to about 100 ms apart with immediate initial and final updates. Redirected output uses occasional plain-text blocks. On success, check the reported filename, byte count and resulting image.

Set `JPWS_STATS=1` for a `jpws-stats:` line on standard error once processing has entered the JPEG pipeline. Early argument and input errors can exit without statistics. The line includes operation counts, dimensions, output bytes and final warning status. `first_fallback` is the zero-based position of the first candidate retained with warnings, counting rejected candidates too, or `none`. A later candidate may win.

### Demo videos

https://github.com/user-attachments/assets/f5b87dbf-885e-4cb5-a70c-5879c82f7e20

https://github.com/user-attachments/assets/2e49ea69-7e33-4b43-bcba-cb0a9678a4f7

## Input and output limits

| Item | Enforced limit or requirement |
| --- | --- |
| Cover extension | `.jpg`, `.jpeg`, or `.jfif`, case-insensitive |
| Cover file size | 134–5,242,880 bytes |
| Completed output size | At most 5 MiB (5,242,880 bytes), including the embedded profile |
| Cover dimensions | 400–8,192 pixels on each axis |
| Cover pixel count | At most 25,000,000 pixels |
| JPEG colour space | YCbCr or grayscale only. Other colour spaces, including CMYK, are rejected |
| Script extension | `.ps1`, case-insensitive |
| Script payload size | 10–9,812 bytes after removing any leading 3-byte UTF-8 BOM (up to 9,815 bytes on disk with a BOM) |
| Input file type | Regular files only. Symbolic links in any path component (intermediate or final) are rejected |

Use UTF-8 scripts, with or without a BOM. A leading UTF-8 BOM is removed before embedding. UTF-16/UTF-32 BOMs, embedded NUL bytes (such as headerless UTF-16/UTF-32 or binary data), and malformed UTF-8 byte sequences are rejected.

Quote paths containing spaces or shell metacharacters. Checks apply to the whole path, including directories. Invalid UTF-8, control characters, Unicode line and paragraph separators and bidirectional formatting controls are rejected.

### PowerShell compatibility

The JPEG prefix and `cls;` appear before your script. The encoder uses lexical checks and can miss incompatible syntax.

- It rejects recognised leading `using namespace`, `using module` and `using assembly` statements because PowerShell requires them at the start. It also conservatively rejects `using command`. Use fully qualified names where possible. `Import-Module` can load commands but cannot replace [`using module` for classes and enumerations](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_using).
- It rejects recognised leading script attributes such as `[CmdletBinding()]`, `[OutputType(...)]` and attributes before a top-level `param(...)` block.
- It warns about a recognised bare leading `param(...)` and continues. Parameter binding is unreliable in this position. Remove the script-level attributes and parameter block and read switches from `$args`.

```powershell
$Music = $args -contains '-Music'
```

A `param` block inside a function (or a variable attribute such as `[ValidateRange(1,10)]$x = 5`) is unaffected by this placement restriction. Other script dependencies and compatibility requirements still apply to the machine running the image.

## How it works

PowerShell block comments delimit most of the JPEG data. The encoder starts with a clean 20-byte JFIF header, then changes fields inside it. The final patch also changes compressed image data, which decoders process and may report as damaged. A successful local decode establishes compatibility with the tested decoder only.

### File layout

1. **Opening comment in JFIF APP0.** Starting at byte offset `0x0C` (12), `jpws-rs` writes `58 54 57 0A 3C 23`, representing `XTW\n<#`. The opening `<#` starts at offset 16. Bytes 0–15 remain outside the comment.
2. **Script in APP2/ICC.** A profile segment follows the 20-byte JFIF header. Its template contains `#>cls;`, followed by the script, then `\r\n<#\r\n` to comment out the remaining JPEG data.
3. **Closing comment in the final scan.** Ten bytes of compressed data immediately before the EOI marker (`FF D9`) are replaced with the selected tail.

| Mode | Tail bytes |
| --- | --- |
| Default | `9E 23 3E 0D 23 00 00 20 20 00` |
| `-alt` | `00 20 20 00 00 23 3E 0D 23 9E` |

`23 3E` is `#>`. The following `0D 23` starts a new line and a PowerShell line comment for the remaining bytes. The tail is placed in scan data because previous upload tests found that extra post-scan COM and APP2-style segments were stripped.

![JFIF layout](https://github.com/CleasbyCode/jpws/blob/main/demo_image/first_block.png)

![Image before upload](https://github.com/CleasbyCode/jpws/blob/main/demo_image/before_tweet.png)

### Cover processing

Like the C++ version, the encoder rebuilds every cover as a progressive JPEG, even when the input contains no `#>`. It applies EXIF orientation, discards source metadata and leaves the original file untouched.

1. **Choose the initial path.** After header and limit checks, count compressed data across scans up to EOI, excluding headers and trailing bytes. At 1 MiB (1,048,576 bytes) or more, skip the coefficient transform and decode the original for pixel recompression. Apply orientation to the pixels as needed.
2. **For smaller scans**, first try a lossless coefficient transform where possible. This can retain grayscale or chroma subsampling. Incomplete edge blocks that prevent a perfect transform or an unsupported sampling layout trigger pixel processing instead. For example, swapping axes can turn horizontal 4×1 luma sampling into vertical 1×4 sampling. The pixel path starts at quality 97 with accurate DCT.
3. **Screen each candidate.** Require space for the profile within 5 MiB, a normalised JFIF header and no premature `#>` in the candidate JPEG. The ten-byte patch must fit after the last header or restart marker in the final scan without splitting an `FF 00` stuffed pair. A short scan can disqualify an individual candidate, even for a valid solid-colour cover.
4. **Check the patched coefficients.** Temporarily apply the selected tail and ask libjpeg to decode the coefficients. Reject fatal errors, accept a warning-free result immediately and keep the first candidate with recoverable warnings as a fallback. Search order determines preference. The encoder does not measure perceptual quality.

#### Recompression and resizing

Pixel encodes use progressive 4:4:4. At the oriented dimensions, the encoder searches from quality 97 down to 75, skipping an initial 97 encode already tested. It uses accurate DCT at 97 and 96. At lower qualities it tries fast then accurate DCT unless a large result prompts a coarse step. Size determines the quality decrement of 1, 3 or 6, shortened if needed to land on 75. After saving a fallback, the encoder checks up to eight further candidates at these dimensions before using it.

Resizing starts only if no candidate was usable at the original dimensions. Each resize uses the retained source pixels. There are at most 300 possible resize indices. If the shorter side is at most 700 pixels, index `n` removes `n` pixels from it. Otherwise indices 1 through 300 span a one-pixel reduction through the 400-pixel floor. The other side scales proportionally with rounding to the nearest pixel.

Quality at one-based index `n` is `97 - 2 × floor((n - 1) / 15)`. Steps of 1, 4, 10 or 24 can skip indices, so a quality level may get fewer than 15 encodes. The last step shortens as needed to reach the floor. After saving a resize fallback, the encoder checks up to 16 more consecutive indices for a warning-free result.

#### Processing budget

By default, `jpws-rs` enforces a weighted pixel-work budget of **2,000,000,000 pixel-operations** to bound repeated decode/encode/resize/inspection work on pathological covers.

Use `JPWS_MAX_PIXEL_WORK` to override the limit or set it to zero to disable it.

```sh
JPWS_MAX_PIXEL_WORK=250000000 ./target/release/jpws-rs cover.jpg src/pwsh_scripts/text_sine.ps1
JPWS_MAX_PIXEL_WORK=0 ./target/release/jpws-rs cover.jpg src/pwsh_scripts/text_sine.ps1
```

Each pixel decode, orient, lossless transform, encode, or candidate coefficient inspection charges its pixel count. Each resize additionally charges its source and destination pixel counts. The single final full-pixel decode runs outside this search budget. If the next operation would exceed the configured budget, the program exits without saving output. CPU costs vary by operation, so the budget cannot enforce a wall-clock timeout.

### Final validation

The encoder assembles the selected image and profile, checks the tail placement again and writes the tail and opening comment. It then asks libjpeg to decode every scanline into pixels, including inverse DCT, upsampling and colour conversion where applicable. This checks the complete file and can produce different diagnostics from coefficient screening.

A fatal final decode error prevents saving. Recoverable final warnings produce a note and allow publication. Neither outcome predicts how an online service will process the file.

## Sharing on X-Twitter

The project's upload observations include preservation of the early JFIF comment and first APP2/ICC profile in tested images, removal of extra post-scan metadata segments, and changes to final scan bytes. Some progressive JPEGs were not fully re-encoded. These observations are undated. Platform processing can change.

To check a particular result, follow these steps.

1. Generate the output and inspect it locally.
2. Post it to X-Twitter.
3. Expand the posted image before saving it or copying its image address.
4. Obtain the original-size variant where available, rather than a preview or a URL explicitly requesting `name=medium`.
5. Compare the download with your trusted local output using `cmp` or a trusted digest. If it differs, inspect the entire file, including the script and comment boundaries, before considering execution.

Expanding the image helps avoid a preview, but does not prove that the downloaded file is original or that its payload survived. Verify the result after download.

Use the default mode first. If the downloaded tail changed, try the other layout.

```sh
jpws-rs -alt cover.jpg src/pwsh_scripts/text_sine.ps1
```

If both modes fail, change the cover, crop or scale it, or re-save it with different compression before trying again. Repeating identical inputs and settings with the same build normally produces identical image bytes. Only the random output filename changes. Reposting those bytes may test platform variability, but does not create a new local encoding.

## Downloading and running an embedded script

These examples use PowerShell 7.2 or newer. The shared CLI tests exercise a harmless fixture when `pwsh` is installed. Compatibility with other versions and Windows PowerShell 5.1 is unverified.

> **Leading header error.** On Linux with PowerShell 7.5.4, the interpreter treated bytes 0–15 before the opening comment as a command. It recorded one non-terminating `CommandNotFoundException` on standard error and in `$Error` before running `cls;` and the script. Clearing the screen can hide the message. Behaviour may differ with the host and error settings. Investigate unexpected commands or errors before proceeding.

### Download

Use a fresh directory and the intended original-size image URL. In Bash on Linux with `wget` installed, download the image as follows.

```bash
read -r -p 'Original-size image URL: ' image_url
wget -O downloaded.jpg -- "$image_url"
```

On Windows, use a PowerShell session. Since PowerShell 7.2, [`pwsh -File` requires a `.ps1` filename on Windows](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_pwsh?view=powershell-7.5).

```powershell
$imageUrl = Read-Host 'Original-size image URL'
Invoke-WebRequest -Uri $imageUrl -OutFile .\downloaded.ps1 -ErrorAction Stop
```

If you already saved the image manually, use `Rename-Item -LiteralPath .\downloaded.jpg -NewName downloaded.ps1` instead.

### Verify before running

Stop if the download failed. Compare the entire file with a trusted original. For example, compute its SHA-256 digest with `sha256sum downloaded.jpg` on Linux or `Get-FileHash -LiteralPath .\downloaded.ps1 -Algorithm SHA256` in PowerShell. Check against a digest obtained independently from a trusted source. A digest alone cannot establish safety. Review the embedded script and surrounding bytes. Leave unverified files blocked and do not execute them.

On Windows, if a reviewed, trusted file carries a download mark, follow your organisation's policy. [`Unblock-File`](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.utility/unblock-file?view=powershell-7.5) removes that mark and leaves execution policy unchanged. Use it only when necessary and permitted.

```powershell
Unblock-File -LiteralPath .\downloaded.ps1
```

### Run a trusted file

On Linux, `pwsh` accepts the JPEG extension.

```sh
pwsh -File ./downloaded.jpg
```

On Windows, use PowerShell 7 and the reviewed `.ps1` file.

```powershell
pwsh -File .\downloaded.ps1
```

Append any script arguments after the filename.

### Published demos

These Linux examples assume you have independently verified the published images. Their embedded scripts may differ from the local sources. The current `src/pwsh_scripts/matrix_rain.ps1` (8,835 bytes) and `game_of_life.ps1` (9,668 bytes) fit within the 9,812-byte payload limit. The commented versions, `matrix_rain_comments.ps1` (13,126 bytes) and `game_of_life_comments.ps1` (14,689 bytes), exceed it and cannot be embedded as supplied.

The local `text_sine.ps1` (6,222 bytes) also fits. On Linux and macOS it requires PowerShell 7.2 or newer. Its optional `-Music` switch streams remote audio and requires `mpv` or `cvlc` on PATH there.

Rainbow Dragon

```sh
pwsh -File demo_image/rainbow_dragon_text_sine_powershell.jpg -Music
```

Matrix Rain supports optional music on Linux.

```sh
pwsh -File demo_image/matrix_rain_powershell.jpg -Music
```

![Matrix Rain demo](https://github.com/CleasbyCode/jpws/blob/main/demo_image/matrix_rain_powershell.jpg)

Conway's Game of Life takes the board width, board height, step count and optional `-Sound` switch.

```sh
pwsh -File demo_image/game_of_life_powershell.jpg 200 60 1000 -Sound
```

![Game of Life demo](https://github.com/CleasbyCode/jpws/blob/main/demo_image/game_of_life_powershell.jpg)

## Tests and parity

Run the Rust unit tests and release build from the project root (`jpws-rs`, or `rust_port` inside the full `jpws` repository):

```sh
cargo test --locked
cargo build --release --locked
```

When the C++ `jpws` source tree is also present (for example from `rust_port` in the full `jpws` repository), you can run the shared CLI and golden suites against the Rust binary:

```sh
JPWS="$PWD/target/release/jpws-rs" bash ../src/tests/run_cli_tests.sh
JPWS_BIN="$PWD/target/release/jpws-rs" bash ../src/tests/run_golden_tests.sh
```

The shared suites require the C++ build dependencies (see the [C++ README](https://github.com/CleasbyCode/jpws#build-on-linux)), Python 3 and standard Linux shell utilities. The CLI suite uses `mkfifo` and `timeout`, and the golden suite requires `ffmpeg`. Installing `pwsh` enables the CLI suite's optional PowerShell parser checks as well as a harmless execution regression test (checking stdout, stderr, and exit status independently).

- Rust unit tests cover argument/file handling, bounds, orientation, profile lengths, optional work limits, tail safety, raw RGB resizer parity and output publication.
- CLI tests cover argument/file handling, script-size boundaries, profile layout, and redirected progress output.
- Golden tests check both stored fixtures and freshly generated outputs using structural checks and independent JPEG decoders.

Matching the C++ output byte for byte is a goal for equivalent builds on the same machine. From `rust_port` inside the full `jpws` repository, build both versions with default settings and run each in its own directory.

```sh
bash ../src/compile_jpws.sh
work="$(mktemp -d)"
mkdir "$work/cpp" "$work/rust"
cover="$PWD/../src/tests/testdata/covers/cover.jpg"
script="$PWD/src/pwsh_scripts/text_sine.ps1"
cpp="$PWD/../src/jpws"
rust="$PWD/target/release/jpws-rs"
(cd "$work/cpp" && "$cpp" "$cover" "$script")
(cd "$work/rust" && "$rust" "$cover" "$script")
cmp "$work"/cpp/jpws_*.jpg "$work"/rust/jpws_*.jpg && echo identical
```

Different platforms, libraries and compiler settings can affect the result.

These suites test local behaviour. They do not upload images or establish current X-Twitter compatibility.

## Third-party libraries

- [`stb_image_resize2`](https://github.com/nothings/stb_image_resize), by Jeff Roberts (v2) and Jorge L Rodriguez. The port vendors its own copy at [`src/stb_image/include/stb_image_resize2.h`](src/stb_image/include/stb_image_resize2.h) (compiled via [`stb_resize.c`](src/cshim/stb_resize.c)), which is a **trimmed subset of version 2.50** retaining only the 3-channel RGB 8-bit sRGB (`STBIR_RGB` + `STBIR_TYPE_UINT8_SRGB`), clamped-edge, single-split Mitchell downsampling gather path (`1 <= output < input <= 8192` and vertical gather filter width `<= 128`, about a 32:1 vertical downscale limit), and kept byte-identical to the C++ tree's copy (verified by the unit tests when both trees are present). See [the bundled license](src/stb_image/LICENSE.md).
- [libjpeg-turbo](https://github.com/libjpeg-turbo/libjpeg-turbo), providing the TurboJPEG and libjpeg APIs via maintained system packages. Hand-written Rust bindings call TurboJPEG, and [`warning_check.c`](src/cshim/warning_check.c) uses libjpeg for coefficient inspection and full decoding. See its [license](https://github.com/libjpeg-turbo/libjpeg-turbo/blob/main/LICENSE.md).
- [`libc`](https://crates.io/crates/libc), supplying system calls and C types.
- [`cc`](https://crates.io/crates/cc), building the C shims.

Keep distribution `libturbojpeg0-dev` / `libjpeg-dev` packages up to date for security fixes. When updating `stb_image_resize2.h` from upstream `nothings/stb_image_resize`, do not blindly overwrite it with the full upstream header — re-apply the `jpws` subset trim, keep both the C++ and Rust copies byte-identical, record the new version number here and in the [main README](../README.md#third-party-libraries), rebuild both versions and rerun the tests above.

This software is based in part on the work of the Independent JPEG Group.
