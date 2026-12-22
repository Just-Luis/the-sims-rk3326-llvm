//! Real-binary x86 / x87 / IAT inventory over decoded guest instructions.
//! Pure `std` opcode/x87/IAT inventory.

use crate::pe::PeInfo;
use crate::frontend::DiscoveredFunctions;
use crate::x86::types::{Insn, Mnem, Operand, Rep};
use std::collections::{BTreeMap, BTreeSet};

/// Cumulative opcode, operand-form and import inventory for the mapped images.
#[derive(Debug, serde::Serialize)]
pub struct OpcodeAudit {
    pub function_count: usize,
    pub block_count: usize,
    pub instruction_count: usize,
    pub diagnostic_count: usize,
    pub ud2_gap_count: usize,
    pub mnem_counts: BTreeMap<String, usize>,
    pub mnem_forms: BTreeMap<String, usize>,
    pub x87_opcodes: BTreeMap<String, usize>,
    pub rep_ops: BTreeMap<String, usize>,
    pub fs_mem_ops: BTreeMap<String, usize>,
    pub switch_jump_count: usize,
    pub switch_target_total: usize,
    pub iat_imports_by_dll: BTreeMap<String, Vec<String>>,
}

/// Walk every discovered function, block and instruction once.
pub(crate) fn collect_audit(
    funcs: &DiscoveredFunctions,
    diagnostics: &[String],
    executable: &PeInfo,
    modules: &[(u32, PeInfo)],
) -> OpcodeAudit {
    let mut audit = OpcodeAudit {
        function_count: funcs.len(),
        block_count: 0,
        instruction_count: 0,
        diagnostic_count: diagnostics.len(),
        ud2_gap_count: 0,
        mnem_counts: BTreeMap::new(),
        mnem_forms: BTreeMap::new(),
        x87_opcodes: BTreeMap::new(),
        rep_ops: BTreeMap::new(),
        fs_mem_ops: BTreeMap::new(),
        switch_jump_count: 0,
        switch_target_total: 0,
        iat_imports_by_dll: BTreeMap::new(),
    };
    for (blocks, _) in funcs.values() {
        audit.block_count += blocks.len();
        for insn in blocks.iter().flat_map(|block| &block.insns) {
            audit.record(insn);
        }
    }
    // Module imports keep preferred-base addresses; only names matter here.
    let images = std::iter::once(&executable.imports)
        .chain(modules.iter().map(|(_, info)| &info.imports));
    let mut by_dll: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for import in images.flatten() {
        let entry = match (&import.name, import.ordinal) {
            (Some(name), _) => name.clone(),
            (None, Some(ordinal)) => format!("#{ordinal}"),
            (None, None) => continue,
        };
        by_dll
            .entry(import.dll.to_ascii_lowercase())
            .or_default()
            .insert(entry);
    }
    audit.iat_imports_by_dll = by_dll
        .into_iter()
        .map(|(dll, entries)| (dll, entries.into_iter().collect()))
        .collect();
    audit
}

fn tally(map: &mut BTreeMap<String, usize>, key: String) {
    *map.entry(key).or_default() += 1;
}

impl OpcodeAudit {
    fn record(&mut self, insn: &Insn) {
        self.instruction_count += 1;
        if insn.mnem == Mnem::Ud2 {
            self.ud2_gap_count += 1;
        }
        if !insn.switch_targets.is_empty() {
            self.switch_jump_count += 1;
            self.switch_target_total += insn.switch_targets.len();
        }
        tally(&mut self.mnem_counts, format!("{:?}", insn.mnem));
        tally(&mut self.mnem_forms, form_key(insn));
        if insn.mnem == Mnem::Fpu {
            if let Some(key) = x87_key(insn) {
                tally(&mut self.x87_opcodes, key);
            }
        }
        if insn.rep != Rep::None {
            tally(&mut self.rep_ops, rep_key(insn));
        }
        for operand in &insn.ops {
            if let Operand::Mem(m) = operand {
                if m.fs {
                    tally(
                        &mut self.fs_mem_ops,
                        format!("{:?}(m{})", insn.mnem, m.size * 8),
                    );
                }
            }
        }
    }

    /// Render the inventory as a Markdown report.
    pub fn to_markdown(&self) -> String {
        let mut out = String::from("# Real-Binary x86 / x87 / IAT Inventory\n\n");

        let summary = [
            ("Functions", self.function_count),
            ("Basic blocks", self.block_count),
            ("Instructions", self.instruction_count),
            ("Diagnostics", self.diagnostic_count),
            ("UD2 decode gaps", self.ud2_gap_count),
            ("Switch jumps", self.switch_jump_count),
            ("Switch case targets", self.switch_target_total),
        ];
        let rows: Vec<Vec<String>> = summary
            .iter()
            .map(|(metric, value)| vec![(*metric).to_owned(), value.to_string()])
            .collect();
        out.push_str("## Summary\n\n");
        out.push_str(&table(&["Metric", "Value"], &rows));

        let rows: Vec<Vec<String>> = ranked(&self.mnem_counts)
            .into_iter()
            .map(|(mnem, count)| {
                let share = if self.instruction_count == 0 {
                    0.0
                } else {
                    count as f64 * 100.0 / self.instruction_count as f64
                };
                vec![
                    format!("`{mnem}`"),
                    count.to_string(),
                    format!("{share:.2}%"),
                ]
            })
            .collect();
        out.push_str("\n## Mnemonic Frequencies\n\n");
        out.push_str(&table(&["Mnemonic", "Count", "% of instructions"], &rows));

        for (heading, map) in [
            ("Top / Complete Operand Forms", &self.mnem_forms),
            ("Distinct x87 FPU Opcodes", &self.x87_opcodes),
            ("`REP` String Instructions", &self.rep_ops),
            ("`FS:` Segment Instructions", &self.fs_mem_ops),
        ] {
            let rows: Vec<Vec<String>> = ranked(map)
                .into_iter()
                .map(|(form, count)| vec![format!("`{form}`"), count.to_string()])
                .collect();
            out.push_str(&format!("\n## {heading}\n\n"));
            out.push_str(&table(&["Form", "Count"], &rows));
        }

        let rows: Vec<Vec<String>> = self
            .iat_imports_by_dll
            .iter()
            .flat_map(|(dll, entries)| {
                entries
                    .iter()
                    .map(move |entry| vec![dll.clone(), format!("`{entry}`")])
            })
            .collect();
        out.push_str("\n## Static IAT Imports Grouped by DLL\n\n");
        out.push_str(&table(&["DLL", "Import"], &rows));
        out
    }
}

/// Operand signature such as `r32`, `fs:m16`, `m8`, `imm` or `st`.
fn operand_form(operand: &Operand) -> String {
    match operand {
        Operand::Reg { size, .. } => format!("r{}", size * 8),
        Operand::Mem(m) if m.fs => format!("fs:m{}", m.size * 8),
        Operand::Mem(m) => format!("m{}", m.size * 8),
        Operand::Imm(_) => "imm".to_owned(),
        Operand::St(_) => "st".to_owned(),
    }
}

/// `Mov(r32, m32)`, `Fpu(st)`, `Call(rel32)` — a coarse operand shape per mnemonic.
fn form_key(insn: &Insn) -> String {
    if insn.mnem == Mnem::Fpu {
        let form = if matches!(insn.ops.get(1), Some(Operand::St(_))) {
            "reg"
        } else {
            "mem"
        };
        return format!("Fpu({form})");
    }
    if insn.ops.is_empty() {
        return if insn.rel.is_some() {
            format!("{:?}(rel32)", insn.mnem)
        } else {
            format!("{:?}()", insn.mnem)
        };
    }
    let forms: Vec<String> = insn.ops.iter().map(operand_form).collect();
    format!("{:?}({})", insn.mnem, forms.join(", "))
}

/// Raw two-byte x87 escape plus whether the second byte selects ST(i).
fn x87_key(insn: &Insn) -> Option<String> {
    let raw = match insn.ops.first() {
        Some(Operand::Imm(value)) => *value as u32 & 0xffff,
        _ => return None,
    };
    let form = if matches!(insn.ops.get(1), Some(Operand::St(_))) {
        "reg"
    } else {
        "mem"
    };
    Some(format!("{raw:#06x} ({form})"))
}

/// `WhileEqual Movs w=4` — the REP prefix, string mnemonic and element width.
fn rep_key(insn: &Insn) -> String {
    let width = match insn.ops.first() {
        Some(Operand::Imm(width)) => *width,
        _ => 0,
    };
    format!("{:?} {:?} w={}", insn.rep, insn.mnem, width)
}

/// Descending count, ties broken lexicographically for a stable report.
fn ranked(map: &BTreeMap<String, usize>) -> Vec<(&str, usize)> {
    let mut rows: Vec<(&str, usize)> = map.iter().map(|(key, &n)| (key.as_str(), n)).collect();
    rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    rows
}

fn escape_cell(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '|' => escaped.push_str("\\|"),
            '\\' => escaped.push_str("\\\\"),
            '\n' | '\r' => escaped.push(' '),
            _ => escaped.push(ch),
        }
    }
    escaped
}

/// One GitHub-flavored Markdown table; `_(none)_` marks an empty section.
fn table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let mut out = String::new();
    let line = |out: &mut String, cells: &mut dyn Iterator<Item = &str>| {
        out.push('|');
        for cell in cells {
            out.push(' ');
            out.push_str(&escape_cell(cell));
            out.push_str(" |");
        }
        out.push('\n');
    };
    line(&mut out, &mut headers.iter().copied());
    line(&mut out, &mut std::iter::repeat_n("---", headers.len()));
    for row in rows {
        line(&mut out, &mut row.iter().map(String::as_str));
    }
    if rows.is_empty() {
        out.push_str("\n_(none)_\n");
    }
    out
}
