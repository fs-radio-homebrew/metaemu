use std::fs;

fn main() {
    let core = fs::read("../dump/core_0286_from_isu.bin").unwrap();
    println!("Core size: {} bytes", core.len());
    
    // Look for strings referencing the audio driver and their addresses
    let strings = [
        "audioInitialise",
        "audioSetPower",
        "audioSetSource",
        "audioSetEqualizer",
        "audioSetBass",
        "audioSetTreble",
        "audioDriverSetMute",
        "audioSetAttenuation",
        "audioSetSystemMute",
        "audioSetUserMute",
    ];
    
    for s in strings {
        if let Some(pos) = core.windows(s.len()).position(|w| w == s.as_bytes()) {
            println!("'{}' at offset {:#x}", s, pos);
        }
    }
}
