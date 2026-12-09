use metaemu_core::hwdetect;

fn main() {
    let core = std::fs::read("../dump/core_0286_from_isu.bin").unwrap();
    println!("Core size: {} bytes", core.len());
    
    // Find init sequences for the audio driver
    let inits = hwdetect::init_sequences(&core);
    println!("Found {} init sequences", inits.len());
    for (off, bytes) in inits {
        // Check if it might be audio-related (writes to SCB2 0x02043700 area)
        // or contains PT2314-like commands
        let h: Vec<String> = bytes.iter().map(|x| format!("{:02X}", x)).collect();
        // Print sequences longer than 10 bytes
        if bytes.len() > 10 {
            println!("Init @core+{:#x} ({} bytes): {}", off, bytes.len(), h.join(" "));
        }
    }
}
