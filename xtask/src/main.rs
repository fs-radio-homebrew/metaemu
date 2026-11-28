//! xtask: Code generation for metaemu
//! Parses metag.slaspec (SLEIGH) and generates Rust instruction decoder

use anyhow::Result;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

fn main() -> Result<()> {
    let sla_path = Path::new("../ghidra-metag/data/languages/metag.slaspec");
    let content = fs::read_to_string(sla_path)?;

    println!("Parsing SLEIGH spec from {}", sla_path.display());

    let spec = parse_sleigh(&content)?;

    // Generate decoder
    let decoder_code = generate_decoder(&spec)?;

    let out_path = Path::new("../metaemu-core/src/decoder_gen.rs");
    std::fs::create_dir_all(out_path.parent().unwrap())?;
    fs::write(out_path, decoder_code)?;
    println!("Generated decoder at {}", out_path.display());

    // Generate register mapping
    let reg_code = generate_registers(&spec)?;
    let reg_path = Path::new("../metaemu-core/src/registers_gen.rs");
    std::fs::create_dir_all(reg_path.parent().unwrap())?;
    fs::write(reg_path, reg_code)?;
    println!("Generated registers at {}", reg_path.display());

    Ok(())
}

/// Parsed SLEIGH specification
struct SleighSpec {
    registers: HashMap<String, RegisterDef>,
    tokens: TokenDef,
    constructors: Vec<Constructor>,
    opcodes: HashMap<u32, Vec<Constructor>>, // major opcode -> constructors
}

#[derive(Clone)]
struct RegisterDef {
    name: String,
    offset: u32,
    size: u32,
    space: String,
    unit: u8, // 0=D0, 1=D1, 2=A0, 3=A1, 4=TR, 5=flags, 6=PC/TXRPT
    index: u8,
}

struct TokenDef {
    fields: HashMap<String, TokenField>,
}

struct TokenField {
    name: String,
    msb: u32,
    lsb: u32,
}

#[derive(Clone)]
struct Constructor {
    name: String,
    pattern: u32,
    mask: u32,
    operands: Vec<Operand>,
    pcode: String,
    opcode_major: u32,
    opcode_minor: Option<u32>,
}

#[derive(Clone)]
struct Operand {
    name: String,
    kind: OperandKind,
}

#[derive(Clone)]
enum OperandKind {
    Register(String), // register name
    Immediate(u32, u32), // msb, lsb
    SignedImmediate(u32, u32),
    Bitfield(u32, u32),
    Relocation,
}

fn parse_sleigh(content: &str) -> Result<SleighSpec> {
    let mut spec = SleighSpec {
        registers: HashMap::new(),
        tokens: TokenDef { fields: HashMap::new() },
        constructors: Vec::new(),
        opcodes: HashMap::new(),
    };

    // Parse register definitions
    for line in content.lines() {
        let line = line.trim();
        if line.starts_with("define register") {
            // define register offset=0x000 size=4 [ D0Re0 D0Ar6 ... ]
            let parts: Vec<&str> = line.split_whitespace().collect();
            let offset = parts.iter().find(|p| p.starts_with("offset="))
                .and_then(|p| u32::from_str_radix(&p[7..].trim_end_matches(';'), 16).ok()).unwrap_or(0);
            let space = parts.iter().find(|p| p.starts_with("type="))
                .and_then(|p| Some(p[5..].trim_end_matches(';').to_string())).unwrap_or("ram".to_string());

            // Extract register names from [ ... ]
            if let Some(start) = line.find('[') {
                if let Some(end) = line.find(']') {
                    let regs_str = &line[start+1..end];
                    for (idx, reg_name) in regs_str.split_whitespace().enumerate() {
                        let unit = if idx < 32 { 0 } else if idx < 64 { 1 } else if idx < 96 { 2 } else if idx < 128 { 3 } else { 4 };
                        spec.registers.insert(reg_name.to_string(), RegisterDef {
                            name: reg_name.to_string(),
                            offset,
                            size: 4,
                            space: space.clone(),
                            unit,
                            index: (idx % 32) as u8,
                        });
                    }
                }
            }
        }

        // Parse token definition
        if line.starts_with("define token") {
            let line = line.trim_start_matches("define token");
            let line = line.trim();
            let paren_end = line.find(')').unwrap_or(0);
            let fields_str = &line[paren_end+1..];

            for field in fields_str.split_whitespace() {
                if field.contains('=') && field.contains('(') {
                    let eq = field.find('=').unwrap();
                    let name = &field[..eq];
                    let range = &field[eq+1..];
                    let range = range.trim_matches(|c| c == '(' || c == ')');
                    let parts: Vec<&str> = range.split(',').collect();
                    if parts.len() == 2 {
                        let msb = parts[0].parse().unwrap_or(0);
                        let lsb = parts[1].parse().unwrap_or(0);
                        spec.tokens.fields.insert(name.to_string(), TokenField {
                            name: name.to_string(),
                            msb,
                            lsb,
                        });
                    }
                }
            }
        }
    }

    // Parse constructors (lines with :NAME ... is ... { ... })
    for line in content.lines() {
        let line = line.trim();
        if line.starts_with(':') && line.contains(" is ") {
            if let Some(constructor) = parse_constructor(line) {
                spec.opcodes.entry(constructor.opcode_major).or_default().push(constructor.clone());
                spec.constructors.push(constructor);
            }
        }
    }

    println!("Parsed {} registers, {} token fields, {} constructors",
             spec.registers.len(), spec.tokens.fields.len(), spec.constructors.len());

    Ok(spec)
}

fn parse_constructor(line: &str) -> Option<Constructor> {
    let colon_end = line.find(':')?;
    let rest = &line[colon_end+1..];
    let is_pos = rest.find(" is ")?;
    let name = rest[..is_pos].trim();
    let after_is = &rest[is_pos+4..];

    let brace_pos = after_is.find('{')?;
    let pattern_str = after_is[..brace_pos].trim();
    let pcode = after_is[brace_pos+1..].trim_end_matches('}').trim();

    let mut pattern = 0u32;
    let mut mask = 0u32;
    let mut opcode_major = 0u32;
    let mut opcode_minor = None;

    for token in pattern_str.split('&') {
        let token = token.trim();
        if token.starts_with("op=") {
            let val_str = token[3..].trim();
            if let Ok(val) = u32::from_str_radix(val_str.trim_start_matches("0x"), 16) {
                opcode_major = val;
                pattern |= val << 28;
                mask |= 0xF << 28;
            }
        } else if token.starts_with("minor=") {
            let val_str = token[6..].trim();
            if let Ok(val) = u32::from_str_radix(val_str.trim_start_matches("0x"), 16) {
                opcode_minor = Some(val);
                pattern |= val << 24;
                mask |= 0xF << 24;
            }
        }
    }

    Some(Constructor {
        name: name.to_string(),
        pattern,
        mask,
        operands: Vec::new(),
        pcode: pcode.to_string(),
        opcode_major,
        opcode_minor,
    })
}

fn generate_decoder(spec: &SleighSpec) -> Result<String> {
    let mut code = String::new();

    code.push_str("//! Auto-generated from metag.slaspec\n");
    code.push_str("//! DO NOT EDIT MANUALLY\n\n");
    code.push_str("use crate::{MetaCpu, Memory, MemError};\n");
    code.push_str("use anyhow::Result;\n\n");

    code.push_str("/// Decode and execute a single META instruction\n");
    code.push_str("pub fn decode_and_execute(cpu: &mut MetaCpu, instr: u32) -> Result<u32> {\n");
    code.push_str("    let opcode_major = (instr >> 27) & 0x1F;\n");
    code.push_str("    let opcode_minor = (instr >> 24) & 0x0F;\n\n");

    code.push_str("    match opcode_major {\n");

    for (major, constructors) in &spec.opcodes {
        code.push_str(&format!("        0x{:02X} => {{\n", major));
        code.push_str("            match opcode_minor {\n");

        for ctor in constructors {
            let minor_str = ctor.opcode_minor.map(|m| format!("0x{:X}", m)).unwrap_or("_".to_string());
            code.push_str(&format!("                {} => {{\n", minor_str));
            let pcode_escaped = ctor.pcode.replace('"', "\\\"");
            code.push_str(&format!("                    // {}: {}\n", ctor.name, pcode_escaped));
            code.push_str(&format!("                    todo!(\"Implement {}: {}\");\n", ctor.name, pcode_escaped));
            code.push_str("                }\n");
        }

        code.push_str("                _ => {\n");
        code.push_str("                    log::warn!(\"Unimplemented minor opcode 0x{:X} for major 0x{:X}\", opcode_minor, opcode_major);\n");
        code.push_str("                    Err(anyhow::anyhow!(\"Unimplemented instruction\"))\n");
        code.push_str("                }\n");
        code.push_str("            }\n");
        code.push_str("        }\n");
    }

    code.push_str("        _ => {\n");
    code.push_str("            log::warn!(\"Unknown major opcode 0x{:X}\", opcode_major);\n");
    code.push_str("            Err(anyhow::anyhow!(\"Unknown opcode\"))\n");
    code.push_str("        }\n");
    code.push_str("    }\n");
    code.push_str("}\n");

    Ok(code)
}

fn generate_registers(spec: &SleighSpec) -> Result<String> {
    let mut code = String::new();

    code.push_str("//! Auto-generated register constants from metag.slaspec\n");
    code.push_str("//! DO NOT EDIT MANUALLY\n\n");

    // Group by unit
    let mut by_unit: HashMap<u8, Vec<&RegisterDef>> = HashMap::new();
    for reg in spec.registers.values() {
        by_unit.entry(reg.unit).or_default().push(reg);
    }

    code.push_str("/// D-unit register indices (D0 = unit 0, D1 = unit 1)\n");
    code.push_str("pub mod dregs {\n");
    for unit in [0, 1] {
        let unit_name = if unit == 0 { "d0" } else { "d1" };
        code.push_str(&format!("    pub mod {} {{\n", unit_name));
        if let Some(regs) = by_unit.get(&unit) {
            for reg in regs {
                code.push_str(&format!("        pub const {}: usize = {};\n", reg.name, reg.index));
            }
        }
        code.push_str("    }\n");
    }
    code.push_str("}\n\n");

    code.push_str("/// A-unit register indices (A0 = unit 2, A1 = unit 3)\n");
    code.push_str("pub mod aregs {\n");
    for unit in [2, 3] {
        let unit_name = if unit == 2 { "a0" } else { "a1" };
        code.push_str(&format!("    pub mod {} {{\n", unit_name));
        if let Some(regs) = by_unit.get(&unit) {
            for reg in regs {
                code.push_str(&format!("        pub const {}: usize = {};\n", reg.name, reg.index));
            }
        }
        code.push_str("    }\n");
    }
    code.push_str("}\n\n");

    code.push_str("/// Special register offsets in TR space\n");
    code.push_str("pub mod special {\n");
    if let Some(regs) = by_unit.get(&4) {
        for reg in regs {
            code.push_str(&format!("    pub const {}: u32 = 0x{:03X};\n", reg.name, reg.offset));
        }
    }
    if let Some(regs) = by_unit.get(&5) {
        for reg in regs {
            code.push_str(&format!("    pub const {}: u32 = 0x{:03X};\n", reg.name, reg.offset));
        }
    }
    if let Some(regs) = by_unit.get(&6) {
        for reg in regs {
            code.push_str(&format!("    pub const {}: u32 = 0x{:03X};\n", reg.name, reg.offset));
        }
    }
    code.push_str("}\n");

    Ok(code)
}
