//! jpws-rs — JPG-PowerShell polyglot generator.

use jpws_rs::args;
use jpws_rs::file_utils::{read_file, FileTypeCheck, MAX_IMAGE_FILE_SIZE};
use jpws_rs::jpeg_process::{ensure_image_compatible_with_stats, JpegPipelineStats};
use jpws_rs::output_file::write_output_file;
use jpws_rs::polyglot::{
    build_profile_payload, build_validated_output, inspect_leading_script_construct,
    reject_unsupported_leading_script_construct, reject_unsupported_text_encoding, strip_utf8_bom,
    warn_if_leading_construct_is_param_block,
};
use std::io::Write as _;

fn print_pipeline_stats(s: &JpegPipelineStats, bytes: usize, had_warnings: bool, status: &str) {
    let fb = s.first_fallback_pos.map_or_else(|| "none".to_string(), |p| p.to_string());
    let _ = writeln!(
        std::io::stderr(),
        "jpws-stats: status={status} transforms={} decodes={} encodes={} resizes={} \
         inspections={} first_fallback={fb} dims={}x{} bytes={bytes} warnings={}",
        s.transforms, s.decodes, s.encodes, s.resizes, s.inspections,
        s.final_width, s.final_height, if had_warnings { "yes" } else { "no" },
    );
}

fn main() {
    if unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) } == libc::SIG_ERR {
        let _ = writeln!(std::io::stderr(), "\nOutput Error: Could not configure broken pipe handling.\n");
        std::process::exit(1);
    }
    let args_vec: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if let Err(msg) = run(&args_vec) {
        let _ = writeln!(std::io::stderr(), "\n{msg}\n");
        std::process::exit(1);
    }
}

fn run(args_vec: &[std::ffi::OsString]) -> Result<(), String> {
    let report_stats = std::env::var("JPWS_STATS").as_deref() == Ok("1");
    let Some(prog_args) = args::parse_os(args_vec)? else {
        return Ok(());
    };

    let pwsh_file_vec = read_file(&prog_args.pwsh_file_path, FileTypeCheck::ScriptFile)?;
    reject_unsupported_text_encoding(&pwsh_file_vec)?;
    let script_bytes = strip_utf8_bom(&pwsh_file_vec);
    let leading = inspect_leading_script_construct(script_bytes);
    reject_unsupported_leading_script_construct(leading)?;
    let profile_vec = build_profile_payload(script_bytes)?;

    let mut image_file_vec = read_file(&prog_args.image_file_path, FileTypeCheck::CoverImage)?;
    warn_if_leading_construct_is_param_block(leading);

    let mut stats = JpegPipelineStats::default();
    let mut had_warnings = false;
    let res = (|| -> Result<(String, usize), String> {
        ensure_image_compatible_with_stats(
            &mut image_file_vec,
            MAX_IMAGE_FILE_SIZE - profile_vec.len(),
            Some(prog_args.option),
            Some(&mut stats),
        )?;
        let _ = writeln!(std::io::stdout());
        let validated = build_validated_output(&image_file_vec, &profile_vec, prog_args.option)?;
        had_warnings = validated.had_warnings;
        let total = validated.bytes.len();
        let name = write_output_file(&validated.bytes)?;
        Ok((name, total))
    })();

    let (output_filename, total_output_size) = match res {
        Ok(pair) => pair,
        Err(err) => {
            if report_stats {
                print_pipeline_stats(&stats, 0, had_warnings, "error");
            }
            return Err(err);
        }
    };

    let write_res = {
        let mut out = std::io::stdout().lock();
        writeln!(
            out,
            "\nSaved JPG-PowerShell polyglot image: {output_filename} ({total_output_size} bytes).\n\
             \nComment-block close sequences successfully removed from image.\n\
             \nPlease check to make sure size & quality of cover image is acceptable.\n\
             \nComplete!\n"
        )
        .and_then(|()| out.flush())
    };
    if let Err(err) = write_res {
        if report_stats {
            print_pipeline_stats(&stats, total_output_size, had_warnings, "error");
        }
        return Err(format!(
            "Output Error: Saved \"{output_filename}\", but failed to write to standard output: {err}"
        ));
    }

    if report_stats {
        print_pipeline_stats(&stats, total_output_size, had_warnings, "ok");
    }
    Ok(())
}
