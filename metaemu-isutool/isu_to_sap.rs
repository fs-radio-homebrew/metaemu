use std::env;
use std::fs;

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 3 { eprintln!("Usage: isu_to_sap input.isu output.sap"); std::process::exit(1); }
    let in_path = &args[1]; let out_path = &args[2];
    let data = match fs::read(in_path) { Ok(d) => d, Err(e) => { eprintln!("Failed: {}", e); std::process::exit(1); } };
    if data.len() < 124 { eprintln!("Too small"); std::process::exit(1); }
    // body = ISU[0x7C .. end-16]  (decimal: 76 .. len-16)
    // stored_md5 = ISU[0x6C .. 0x7C] (decimal: 108 .. 112)
    let body = &data[76..data.len()-16];
    let md5 = &data[108..112];
    let mut sap = Vec::new(); sap.extend_from_slice(body); sap.extend_from_slice(md5);
    if let Err(e) = fs::write(out_path, &sap) { eprintln!("Write fail: {}", e); std::process::exit(1); }
    println!("Wrote {} ({} bytes)", out_path, sap.len());
}
