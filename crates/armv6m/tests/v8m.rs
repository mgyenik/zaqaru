//! What ARMv8-M Mainline adds to the system model, as programs: the stack
//! limits, the MPU of bases and limits, and the loads and stores that
//! acquire and release.
//!
//! As in `v7m.rs`, each test is assembly — for a Cortex-M33, on the Pebble
//! emulator machine, whose flash is at zero — with its handlers found by
//! label, ending at a `bkpt` whose immediate says how it ended.

use std::collections::HashMap;
use std::process::Command;

use armv6m::bus::SRAM_BASE;
use armv6m::part::PEBBLE;
use armv6m::scs::cfsr;
use armv6m::scs::exception::*;
use armv6m::state::Core;
use armv6m::{Machine, Outcome};
use object::{Object, ObjectSection, ObjectSymbol};

const CODE: u32 = 0x400;
const STACK_TOP: u32 = SRAM_BASE + 0x9000;

fn assemble(source: &str) -> (Vec<u8>, HashMap<String, u32>) {
    let dir = std::env::temp_dir().join(format!("armv8m-{}-{:?}", std::process::id(), std::thread::current().id()));
    std::fs::create_dir_all(&dir).unwrap();
    let asm = dir.join("test.s");
    let obj = dir.join("test.o");
    std::fs::write(&asm, format!(".syntax unified\n.thumb\n.text\n{source}\n")).unwrap();
    let status = Command::new("clang")
        .args(["--target=thumbv8m.main-none-eabi", "-mcpu=cortex-m33", "-c"])
        .arg(&asm)
        .arg("-o")
        .arg(&obj)
        .status()
        .expect("clang, to assemble the test programs");
    assert!(status.success(), "assembly failed");
    let data = std::fs::read(&obj).unwrap();
    let file = object::File::parse(&*data).unwrap();
    let text = file.section_by_name(".text").unwrap();
    assert!(text.relocations().next().is_none(), "test programs must assemble without relocations");
    let symbols = file
        .symbols()
        .filter(|s| s.section_index() == Some(text.index()) && !s.name().unwrap().starts_with('$'))
        .map(|s| (s.name().unwrap().to_string(), s.address() as u32))
        .collect();
    (text.data().unwrap().to_vec(), symbols)
}

fn machine(source: &str) -> Machine {
    let (code, symbols) = assemble(source);
    let mut image = vec![0u8; CODE as usize + code.len()];
    image[CODE as usize..].copy_from_slice(&code);
    let mut vector = |n: u32, value: u32| image[4 * n as usize..4 * n as usize + 4].copy_from_slice(&value.to_le_bytes());
    vector(0, STACK_TOP);
    for (n, label) in
        [(1, "reset"), (HARD_FAULT, "hard_fault"), (MEM_MANAGE, "mem_manage"), (USAGE_FAULT, "usage_fault"), (SVCALL, "svc")]
    {
        if let Some(offset) = symbols.get(label) {
            vector(n, (CODE + offset) | 1);
        }
    }
    let m = Machine::new(PEBBLE, &image).unwrap();
    assert_eq!(m.core, Core::CortexM33);
    m
}

fn ended(m: &mut Machine, imm: u8) {
    match m.run(10_000_000) {
        Outcome::Breakpoint { imm: got, .. } if got == imm => {}
        other => panic!("expected bkpt #{imm}, got {other:?}; events {:?}", m.events),
    }
}

/// The SCB and MPU addresses the programs use, and a start that enables
/// the three configurable faults.
const PRELUDE: &str = "
    .equ SHCSR, 0xE000ED24
    .equ CFSR, 0xE000ED28
    .equ MMFAR, 0xE000ED34
    .equ MPU_TYPE, 0xE000ED90
    .equ MPU_CTRL, 0xE000ED94
    .equ MPU_RNR, 0xE000ED98
    .equ MPU_RBAR, 0xE000ED9C
    .equ MPU_RLAR, 0xE000EDA0
    .equ MPU_RBAR_A1, 0xE000EDA4
    .equ MPU_RLAR_A1, 0xE000EDA8
    .equ MPU_MAIR0, 0xE000EDC0
    .equ RAM, 0x20000000
    .macro faults
        ldr r0, =SHCSR
        ldr r1, =(7 << 16)
        str r1, [r0]
    .endm
";

fn program(body: &str) -> String {
    format!("{PRELUDE}\n{body}\n.ltorg\n")
}

#[test]
fn the_core_says_what_it_is() {
    let mut m = machine(&program(
        "
        reset:
            ldr r0, =0xE000ED00
            ldr r4, [r0]            @ CPUID
            ldr r0, =MPU_TYPE
            ldr r5, [r0]
            bkpt #0
        ",
    ));
    ended(&mut m, 0);
    // ARM's, architecture 0xF, part 0xD21: a Cortex-M33.
    assert_eq!(m.cpu.r[4] & 0xFF0F_FFF0, 0x410F_D210);
    assert_eq!(m.cpu.r[5], 16 << 8, "sixteen regions, one map");
}

#[test]
fn a_stack_limit_is_read_back_aligned_and_is_not_unprivileged_codes_to_set() {
    let mut m = machine(&program(
        "
        reset:
            ldr r0, =(RAM + 0x1007)
            msr msplim, r0
            mrs r4, msplim
            ldr r0, =(RAM + 0x2000)
            msr psplim, r0
            mrs r5, psplim
            movs r0, #1
            msr control, r0         @ unprivileged
            movs r0, #0
            msr psplim, r0
            mrs r6, psplim          @ reads as zero, unprivileged
            bkpt #0
        ",
    ));
    ended(&mut m, 0);
    assert_eq!(m.cpu.r[4], SRAM_BASE + 0x1000);
    assert_eq!(m.cpu.r[5], SRAM_BASE + 0x2000);
    assert_eq!(m.cpu.r[6], 0);
    assert_eq!(m.cpu.psplim, SRAM_BASE + 0x2000, "the write was ignored");
}

#[test]
fn a_push_below_the_stack_limit_is_a_usage_fault_and_moves_nothing() {
    let mut m = machine(&program(
        "
        reset:
            faults
            ldr r0, =(RAM + 0x8FF8)
            msr msplim, r0
            push {r0, r1}           @ to the limit exactly: allowed
            mov r7, sp
            push {r0}               @ below it
            bkpt #0
        usage_fault:
            ldr r0, =CFSR
            ldr r4, [r0]
            mov r5, sp
            bkpt #1
        ",
    ));
    // The fault's frame would go below the limit too, the stack being
    // full: so it is not pushed, and the handler runs with the pointer at
    // the limit.
    ended(&mut m, 1);
    assert_eq!(m.cpu.r[4] & cfsr::STKOF, cfsr::STKOF);
    assert_eq!(m.cpu.r[7], SRAM_BASE + 0x8FF8, "the push to the limit went through");
    assert_eq!(m.cpu.r[5], SRAM_BASE + 0x8FF8, "and nothing moved the pointer below it");
}

#[test]
fn an_instruction_refused_by_the_limit_faults_at_itself_on_a_stack_with_room_for_the_frame() {
    let mut m = machine(&program(
        "
        reset:
            faults
            ldr r0, =(RAM + 0x4000)
            msr psp, r0
            ldr r0, =(RAM + 0x3FF0)
            msr psplim, r0
            movs r0, #2
            msr control, r0         @ Thread mode on the process stack
            isb
            sub sp, #16             @ to the limit
            mov r6, sp
        over:
            sub sp, #8              @ below it
            bkpt #0
        usage_fault:
            ldr r0, =CFSR
            ldr r4, [r0]
            mrs r5, psp
            bkpt #1
        ",
    ));
    // The frame is the fault's own, and it too would go below the limit:
    // so nothing is pushed, the pointer is left at the limit, and the
    // UsageFault is taken all the same, on the main stack.
    ended(&mut m, 1);
    assert_eq!(m.cpu.r[4] & cfsr::STKOF, cfsr::STKOF);
    assert_eq!(m.cpu.r[6], SRAM_BASE + 0x3FF0);
    assert_eq!(m.cpu.r[5], SRAM_BASE + 0x3FF0, "the process stack pointer stays at its limit");
}

#[test]
fn an_exception_whose_frame_would_cross_the_limit_is_a_stack_overflow() {
    let mut m = machine(&program(
        "
        reset:
            faults
            ldr r0, =(RAM + 0x4000)
            msr psp, r0
            ldr r0, =(RAM + 0x3FF0)     @ 16 bytes of room; a frame is 32
            msr psplim, r0
            movs r0, #2
            msr control, r0
            isb
            svc #0
            bkpt #0
        svc:
            bkpt #2
        usage_fault:
            ldr r0, =CFSR
            ldr r4, [r0]
            mrs r5, psp
            ldr r0, =SHCSR
            ldr r6, [r0]
            bkpt #1
        ",
    ));
    ended(&mut m, 1);
    assert_eq!(m.cpu.r[4] & cfsr::STKOF, cfsr::STKOF);
    assert_eq!(m.cpu.r[5], SRAM_BASE + 0x3FF0, "left at the limit, nothing pushed");
    assert_ne!(m.cpu.r[6] & 1 << 15, 0, "and the supervisor call is still owed");
}

/// Regions for the tests: flash executable by anyone (region 0), the
/// peripherals' private space aside. `ram` is what follows for RAM.
fn mapped(ram: &str, then: &str) -> String {
    program(&format!(
        "
        reset:
            faults
            ldr r0, =MPU_RNR
            movs r1, #0
            str r1, [r0]
            ldr r0, =MPU_RBAR
            ldr r1, =(0x00000000 | 3 << 1)      @ read-only, anyone, executable
            str r1, [r0]
            ldr r0, =MPU_RLAR
            ldr r1, =(0x003FFFE0 | 1)
            str r1, [r0]
            {ram}
            ldr r0, =MPU_CTRL
            movs r1, #5                         @ ENABLE, PRIVDEFENA
            str r1, [r0]
            ldr r7, =(RAM + 0x1000)
            movs r0, #1
            msr control, r0                     @ unprivileged
            isb
            {then}
        mem_manage:
            ldr r0, =CFSR
            ldr r4, [r0]
            ldr r0, =MMFAR
            ldr r5, [r0]
            bkpt #1
        "
    ))
}

/// Region 1: `[RAM + 0x1000, RAM + 0x1020)`, with RBAR's low bits `access`.
fn ram_region(access: &str) -> String {
    format!(
        "
            ldr r0, =MPU_RNR
            movs r1, #1
            str r1, [r0]
            ldr r0, =MPU_RBAR
            ldr r1, =(RAM + 0x1000 | {access})
            str r1, [r0]
            ldr r0, =MPU_RLAR
            ldr r1, =(RAM + 0x1000 | 1)
            str r1, [r0]
        "
    )
}

#[test]
fn a_region_is_its_base_to_its_limit_in_granules_of_32_bytes() {
    // Read and written by anyone, never executed.
    let ram = ram_region("1 << 1 | 1");
    let mut m = machine(&mapped(
        &ram,
        "
            str r7, [r7]            @ the first word
            str r7, [r7, #28]       @ the last
            ldr r6, [r7, #28]
            str r7, [r7, #32]       @ the word past the limit
            bkpt #0
        ",
    ));
    ended(&mut m, 1);
    assert_eq!(m.cpu.r[6], SRAM_BASE + 0x1000);
    // (And MSTKERR: the fault's frame is the unprivileged thread's to push,
    // onto a main stack no region gives it.)
    let both = cfsr::DACCVIOL | cfsr::MMARVALID;
    assert_eq!(m.cpu.r[4] & both, both);
    assert_eq!(m.cpu.r[5], SRAM_BASE + 0x1020);
}

#[test]
fn a_regions_access_bits_say_who_reads_and_who_writes() {
    // 0b11: read-only, to anyone.
    let mut m = machine(&mapped(&ram_region("3 << 1 | 1"), "ldr r6, [r7]\n str r7, [r7]\n bkpt #0"));
    ended(&mut m, 1);
    assert_eq!(m.cpu.r[5], SRAM_BASE + 0x1000);
    // 0b00: privileged code's alone; unprivileged, not even a read.
    let mut m = machine(&mapped(&ram_region("0 << 1 | 1"), "ldr r6, [r7]\n bkpt #0"));
    ended(&mut m, 1);
    assert_eq!(m.cpu.r[5], SRAM_BASE + 0x1000);
    // 0b01: read and written by anyone.
    let mut m = machine(&mapped(&ram_region("1 << 1 | 1"), "str r7, [r7]\n ldr r6, [r7]\n bkpt #0"));
    ended(&mut m, 0);
    assert_eq!(m.cpu.r[6], SRAM_BASE + 0x1000);
}

#[test]
fn execution_from_a_region_marked_never_is_a_fault_and_from_one_not_is_not() {
    // `bx lr` (0x4770) in RAM, called.
    let call = "
            ldr r0, =0x4770
            strh r0, [r7]
            adds r0, r7, #1
            blx r0
            bkpt #0
        ";
    let mut m = machine(&mapped(&ram_region("1 << 1 | 1"), call));
    ended(&mut m, 1);
    assert_eq!(m.cpu.r[4] & cfsr::IACCVIOL, cfsr::IACCVIOL);
    let mut m = machine(&mapped(&ram_region("1 << 1 | 0"), call));
    ended(&mut m, 0);
}

#[test]
fn an_address_in_two_regions_is_in_neither() {
    // Region 2 over the same granule as region 1, both open to anyone.
    let ram = format!(
        "{}
            ldr r0, =MPU_RNR
            movs r1, #2
            str r1, [r0]
            ldr r0, =MPU_RBAR
            ldr r1, =(RAM + 0x1000 | 1 << 1 | 1)
            str r1, [r0]
            ldr r0, =MPU_RLAR
            ldr r1, =(RAM + 0x1040 | 1)
            str r1, [r0]
        ",
        ram_region("1 << 1 | 1")
    );
    let mut m = machine(&mapped(&ram, "str r7, [r7, #0x40]\n ldr r6, [r7, #0x40]\n str r7, [r7]\n bkpt #0"));
    ended(&mut m, 1);
    assert_eq!(m.cpu.r[6], SRAM_BASE + 0x1000, "where only one covers, it decides");
    assert_eq!(m.cpu.r[5], SRAM_BASE + 0x1000, "where both do, the access faults");
}

#[test]
fn the_aliases_are_the_other_regions_of_the_four_the_number_register_is_in() {
    let mut m = machine(&program(
        "
        reset:
            ldr r0, =MPU_RNR
            movs r1, #6             @ of 4 to 7
            str r1, [r0]
            ldr r0, =MPU_RBAR_A1    @ region 5's
            ldr r1, =0x20001002
            str r1, [r0]
            ldr r0, =MPU_RLAR_A1
            ldr r1, =0x20001FF1     @ bit 4 is kept, as Pebble OS's emulator keeps it
            str r1, [r0]
            ldr r0, =MPU_RNR
            movs r1, #5
            str r1, [r0]
            ldr r0, =MPU_RBAR
            ldr r4, [r0]
            ldr r0, =MPU_RLAR
            ldr r5, [r0]
            ldr r0, =MPU_MAIR0
            ldr r1, =0x44FF00AA
            str r1, [r0]
            ldr r6, [r0]
            bkpt #0
        ",
    ));
    ended(&mut m, 0);
    assert_eq!(m.cpu.r[4], 0x2000_1002);
    assert_eq!(m.cpu.r[5], 0x2000_1FF1);
    assert_eq!(m.cpu.r[6], 0x44FF_00AA);
    assert_eq!(m.bus.scs.mpu.regions[6].rbar, 0, "region 6 itself was not written");
}

#[test]
fn acquiring_loads_and_releasing_stores_load_and_store_and_their_exclusives_keep_the_monitor() {
    let mut m = machine(&program(
        "
        reset:
            ldr r7, =(RAM + 0x1000)
            ldr r0, =0x11223344
            stl r0, [r7]
            lda r1, [r7]
            ldab r2, [r7]
            ldah r3, [r7]
            movs r0, #0x55
            stlb r0, [r7]
            ldr r4, [r7]
            ldr r0, =0xBEEF
            stlh r0, [r7]
            ldr r5, [r7]
            @ An exclusive pair that holds, and one a CLREX breaks.
            ldaex r0, [r7]
            adds r0, #1
            stlex r6, r0, [r7]
            ldr r8, [r7]
            ldaexh r0, [r7]
            clrex
            stlexh r9, r0, [r7]
            ldaexb r0, [r7]
            stlexb r10, r0, [r7]
            bkpt #0
        ",
    ));
    ended(&mut m, 0);
    assert_eq!((m.cpu.r[1], m.cpu.r[2], m.cpu.r[3]), (0x1122_3344, 0x44, 0x3344));
    assert_eq!(m.cpu.r[4], 0x1122_3355);
    assert_eq!(m.cpu.r[5], 0x1122_BEEF);
    assert_eq!((m.cpu.r[6], m.cpu.r[8]), (0, 0x1122_BEF0), "the store went through and says so");
    assert_eq!(m.cpu.r[9], 1, "the monitor was cleared: the store did not happen");
    assert_eq!(m.cpu.r[10], 0);
}

#[test]
fn a_core_before_armv8m_has_none_of_it() {
    let source = program(
        "
        reset:
            faults
            ldr r7, =(RAM + 0x1000)
            ldr r0, =(RAM + 0x8FF8)
            msr msplim, r0          @ ignored
            mrs r6, msplim
            push {r0-r3}
            lda r1, [r7]            @ undefined
            bkpt #0
        usage_fault:
            ldr r0, =CFSR
            ldr r4, [r0]
            bkpt #1
        ",
    );
    let mut m = machine(&source);
    m.set_core(Core::CortexM7).unwrap();
    ended(&mut m, 1);
    assert_eq!(m.cpu.r[6], 0);
    assert_eq!(m.cpu.r[4], cfsr::UNDEFINSTR);
}
