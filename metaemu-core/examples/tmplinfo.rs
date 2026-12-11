fn main() {
    for a in std::env::args().skip(1) {
        let w = u32::from_str_radix(a.trim_start_matches("0x"), 16).unwrap();
        match metaemu_core::isa::lookup(w) {
            Some(t) => println!("{:08x} {} opc={:08x} args={:#x} enc={:?}", w, t.name, t.opc, t.args, t.enc),
            None => println!("{:08x} ?", w),
        }
    }
}
