//! jpws-rs — JPG-PowerShell polyglot generator.
//! Thin orchestration glue that mirrors jpws.cpp main().

use jpws_rs::args;
use jpws_rs::file_utils::{read_file, FileTypeCheck, MAX_IMAGE_FILE_SIZE};
use jpws_rs::jpeg_process::{ensure_image_compatible_with_stats, JpegPipelineStats};
use jpws_rs::output_file::write_output_file;
use jpws_rs::polyglot::{
    build_profile_payload, build_validated_output,
    inspect_leading_script_construct, reject_unsupported_leading_script_construct,
    reject_unsupported_text_encoding, strip_utf8_bom, warn_if_leading_construct_is_param_block,
};

fn stats_enabled() -> bool {
    std::env::var("JPWS_STATS").as_deref() == Ok("1")
}

fn print_pipeline_stats(
    stats: &JpegPipelineStats,
    output_bytes: usize,
    had_warnings: bool,
    status: &str,
) {
    let fallback_str = match stats.first_fallback_pos {
        Some(pos) => pos.to_string(),
        None => "none".to_string(),
    };
    eprintln!(
        "jpws-stats: status={status} transforms={} decodes={} encodes={} resizes={} \
         inspections={} first_fallback={fallback_str} dims={}x{} bytes={output_bytes} warnings={}",
        stats.transforms,
        stats.decodes,
        stats.encodes,
        stats.resizes,
        stats.inspections,
        stats.final_width,
        stats.final_height,
        if had_warnings { "yes" } else { "no" },
    );
}

fn main() {
    let args_vec: Vec<std::ffi::OsString> = std::env::args_os().collect();
    match run(&args_vec) {
        Ok(()) => std::process::exit(0),
        Err(msg) => {
            eprintln!("\n{}\n", msg);
            std::process::exit(1);
        }
    }
}

fn run(args_vec: &[std::ffi::OsString]) -> Result<(), String> {
    let report_stats = stats_enabled();
    let prog_args = match args::parse_os(args_vec)? {
        None => return Ok(()), // --info printed; exit 0
        Some(a) => a,
    };

    // Validate and package the small script first so invalid scripts fail fast
    // without reading up to 5 MiB of cover image data.
    let pwsh_file_vec = read_file(&prog_args.pwsh_file_path, FileTypeCheck::ScriptFile)?;
    reject_unsupported_text_encoding(&pwsh_file_vec)?;
    let script_bytes = strip_utf8_bom(&pwsh_file_vec);
    let leading_construct = inspect_leading_script_construct(script_bytes);
    reject_unsupported_leading_script_construct(leading_construct)?;
    let profile_vec = build_profile_payload(script_bytes)?;

    let mut image_file_vec = read_file(&prog_args.image_file_path, FileTypeCheck::CoverImage)?;
    warn_if_leading_construct_is_param_block(leading_construct);

    // ensure_image_compatible always re-encodes the cover (or returns Err),
    // so the image is unconditionally modified on return.
    let mut stats = JpegPipelineStats::default();
    if let Err(err) = ensure_image_compatible_with_stats(
        &mut image_file_vec,
        MAX_IMAGE_FILE_SIZE - profile_vec.len(),
        Some(prog_args.option),
        Some(&mut stats),
    ) {
        if report_stats {
            print_pipeline_stats(&stats, 0, false, "error");
        }
        return Err(err);
    }
    println!();

    let validated = match build_validated_output(&image_file_vec, &profile_vec, prog_args.option) {
        Ok(v) => v,
        Err(err) => {
            if report_stats {
                print_pipeline_stats(&stats, 0, false, "error");
            }
            return Err(err);
        }
    };

    let total_output_size = validated.bytes.len();
    let output_filename = match write_output_file(&validated.bytes) {
        Ok(name) => name,
        Err(err) => {
            if report_stats {
                print_pipeline_stats(&stats, 0, validated.had_warnings, "error");
            }
            return Err(err);
        }
    };

    if report_stats {
        print_pipeline_stats(&stats, total_output_size, validated.had_warnings, "ok");
    }

    println!(
        "\nSaved JPG-PowerShell polyglot image: {} ({} bytes).",
        output_filename, total_output_size
    );

    println!("\nComment-block close sequences successfully removed from image.");
    println!("\nPlease check to make sure size & quality of cover image is acceptable.");
    println!("\nComplete!\n");

    Ok(())
}
