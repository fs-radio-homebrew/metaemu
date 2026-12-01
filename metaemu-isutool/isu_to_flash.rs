use std::env;
use std::fs;

//0x00000 --> bootloadeR?
//0x01080 --> jump???

//0x02d7D --> MKFM stazioni radio?


//0x10800 --> info firmware

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 3 {
        eprintln!("Usage: isu_to_flash input.isu output.bin");
        std::process::exit(1);
    }

    let in_path = &args[1];
    let out_path = &args[2];

    let data = match fs::read(in_path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("Failed: {}", e);
            std::process::exit(1);
        }
    };

    if data.len() < 124 {
        eprintln!("Too small");
        std::process::exit(1);
    }

    // ISU body = data[76..] (skip 76-byte header; note comment mentions 0x7C / 124)
    // Flash dump = 8192 pages * 528 bytes = 4,325,376 bytes, initialized to 0xFF
    let flash_size: usize = 8192 * 528;
    let mut flash = vec![0xFFu8; flash_size];

    // Copy ISU body to flash starting at page 682 (offset 682*528 - 48 = 360,048)
    let isu_body = &data[76..];
    let start_offset: usize = 682 * 528 - 48;
    let available = flash_size.saturating_sub(start_offset);
    let copy_len = std::cmp::min(isu_body.len(), available);

    flash[start_offset..start_offset + copy_len].copy_from_slice(&isu_body[..copy_len]);

    if isu_body.len() > available {
        eprintln!(
            "Warning: truncated! Copied {} of {} ISU body bytes ({} bytes dropped)",
            copy_len,
            isu_body.len(),
            isu_body.len() - copy_len
        );
    } else {
        println!(
            "All {} ISU body bytes copied (out of {} total input bytes)",
            copy_len,
            data.len()
        );
    }

    // Shift FSH1 block from 0x230000..0x2888F0 forward by 0x4000 (16,384 bytes) to 0x234000..0x28C8F0
    let block_start: usize = 0x230000;
    let block_end: usize = 0x2888F0;
    let shift: usize = 0x4000;

    if block_start >= block_end || block_end + shift > flash.len() {
        eprintln!(
            "Error: invalid FSH1 block range ({:#X}..{:#X}) or shift (+{:#X}) exceeds flash size ({:#X})",
            block_start,
            block_end,
            shift,
            flash.len()
        );
        std::process::exit(1);
    }

    let block = flash[block_start..block_end].to_vec();
    flash[block_start..block_end].fill(0xFF);
    flash[block_start + shift..block_end + shift].copy_from_slice(&block);

    println!(
        "Shifted FSH1 block ({} bytes) from {:#X}..{:#X} to {:#X}..{:#X}",
        block.len(),
        block_start,
        block_end,
        block_start + shift,
        block_end + shift
    );

    if let Err(e) = fs::write(out_path, &flash) {
        eprintln!("Write fail: {}", e);
        std::process::exit(1);
    }

    println!(
        "Wrote {} ({} bytes, ISU body copied to flash page 682+)",
        out_path,
        flash.len()
    );
}
