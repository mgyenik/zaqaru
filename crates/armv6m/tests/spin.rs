//! The busy-wait detector (`Machine::spin`): a loop polling a flag that
//! only a timed event can change is skipped to the event, and comes out
//! where running it would have; a loop that changes anything is not.

use armv6m::bus::{FLASH_BASE, SRAM_BASE};
use armv6m::{Machine, Outcome};

/// A G031 running `code` from flash at 0x100, with `literals` after it.
fn g031(code: &[u16], literals: &[u32]) -> Machine {
    let mut image = vec![0u8; 0x200];
    image[0..4].copy_from_slice(&(SRAM_BASE + 0x2000).to_le_bytes());
    image[4..8].copy_from_slice(&(FLASH_BASE + 0x100 | 1).to_le_bytes());
    let mut at = 0x100;
    for halfword in code {
        image[at..at + 2].copy_from_slice(&halfword.to_le_bytes());
        at += 2;
    }
    at = (at + 3) & !3;
    for word in literals {
        image[at..at + 4].copy_from_slice(&word.to_le_bytes());
        at += 4;
    }
    Machine::stm32g031(&image).unwrap()
}

const PS_PER_MS: u64 = 1_000_000_000;

#[test]
fn polling_a_usart_for_tc_is_skipped_to_the_end_of_the_frame() {
    let mut m = g031(
        &[
            0x4805, // ldr r0, =USART2
            0x2109, // movs r1, #UE | TE
            0x6001, // str r1, [r0, #CR1]
            0x21FF, // movs r1, #255
            0x0209, // lsls r1, r1, #8: BRR 0xFF00, a 4 ms bit at 16 MHz
            0x60C1, // str r1, [r0, #BRR]
            0x2150, // movs r1, #'P'
            0x6281, // str r1, [r0, #TDR]
            0x69C2, // loop: ldr r2, [r0, #ISR]
            0x0652, // lsls r2, r2, #25: TC into N
            0xD5FC, // bpl loop
            0xBE00, // bkpt #0
        ],
        &[0x4000_4400],
    );
    let outcome = m.run_until(1000 * PS_PER_MS, u64::MAX);
    assert!(matches!(outcome, Outcome::Breakpoint { .. }), "{outcome:?}");
    // Ten bits of 0xFF00 cycles of 62.5 ns: 40.8 ms.
    let frame = 10 * 0xFF00 * 62_500;
    assert!(m.time >= frame && m.time < frame + PS_PER_MS / 100, "stopped at {} ps", m.time);
    assert!(m.skipped > frame * 9 / 10, "skipped {} ps", m.skipped);
    assert!(m.retired > 100_000, "the iterations skipped count as run: {}", m.retired);
}

#[test]
fn a_countdown_is_run_not_skipped() {
    let mut m = g031(
        &[
            0x4901, // ldr r1, =100000
            0x3901, // loop: subs r1, #1
            0xD1FD, // bne loop
            0xBE00, // bkpt #0
        ],
        &[100_000],
    );
    let outcome = m.run_until(1000 * PS_PER_MS, u64::MAX);
    assert!(matches!(outcome, Outcome::Breakpoint { .. }), "{outcome:?}");
    assert_eq!(m.skipped, 0);
    assert_eq!(m.retired, 1 + 2 * 100_000);
}

#[test]
fn polling_a_counter_that_runs_by_itself_is_not_skipped() {
    let mut m = g031(
        &[
            0x4802, // ldr r0, =SYST_CVR
            0x6801, // loop: ldr r1, [r0]
            0x2900, // cmp r1, #0
            0xD0FC, // beq loop
            0xBE00, // bkpt #0
        ],
        &[0xE000_E018],
    );
    // SysTick is off, so its counter reads zero for ever; the loop does
    // not end, and is not skipped either.
    assert_eq!(m.run_until(10 * PS_PER_MS, u64::MAX), Outcome::Budget);
    assert_eq!(m.skipped, 0);
}


/// A Round 2 waiting as Pebble OS's `pbl_busy_wait_us` is compiled to, with
/// `compare` for its last comparison: r1 is the count, r3 51,200.
fn counted_wait(compare: &[u16]) -> Machine {
    let mut code = vec![
        0xF04F, 0x20E0, // mov.w r0, #0xE000E000
        0xF241, 0x0200, // movw r2, #0x1000
        0xF2CE, 0x0200, // movt r2, #0xE000: the DWT
        0x23C8, // movs r3, #200
        0x021B, // lsls r3, r3, #8
        0x2400, // movs r4, #0
        0xF8D0, 0x1DFC, // loop: ldr.w r1, [r0, #0xDFC]
        0x01CD, // lsls r5, r1, #7
        0xD502, // bpl on
        0x6811, // ldr r1, [r2]
        0x07C9, // lsls r1, r1, #31
        0xD409, // bmi tail
        0xF8D0, 0x1DFC, // on: ldr.w r1, [r0, #0xDFC]
        0xF041, 0x7180, // orr r1, r1, #TRCENA
        0xF8C0, 0x1DFC, // str.w r1, [r0, #0xDFC]
        0x6811, // ldr r1, [r2]
        0xF041, 0x0101, // orr r1, r1, #CYCCNTENA
        0x6011, // str r1, [r2]
        0x6851, // tail: ldr r1, [r2, #4]
        0x4421, // add r1, r4
    ];
    code.extend(compare);
    // blo loop, whose first halfword is the tenth.
    code.push(0xD300 | (9 - (code.len() as i32 + 2)) as u16 & 0xFF);
    code.push(0xBE00); // bkpt #0
    // With no flash table, the boot ROM starts what is at 0x10000.
    let mut flash = vec![0xFF; 0x1_0000];
    flash.extend([0x2000_4000u32, 0x1201_0009].into_iter().flat_map(u32::to_le_bytes));
    flash.extend(code.iter().flat_map(|half| half.to_le_bytes()));
    Machine::new(armv6m::part::SF32LB52J, &flash).unwrap()
}

#[test]
fn a_wait_on_the_cycle_counter_comes_out_as_running_it_does() {
    // cmp r1, r3; and cmp.w r1, #0x10000.
    for (compare, limit) in [(&[0x4299][..], 51_200), (&[0xF5B1, 0x3F80][..], 0x1_0000)] {
        let mut skipping = counted_wait(compare);
        let outcome = skipping.run_until(1000 * PS_PER_MS, u64::MAX);
        assert!(!matches!(outcome, Outcome::Budget), "{outcome:?}");
        assert!(skipping.skipped > 0 && skipping.cpu.r[1] >= limit && skipping.cpu.r[1] < limit + 100, "{}", skipping.cpu.r[1]);

        // One instruction at a time, there is no iteration to skip.
        let mut running = counted_wait(compare);
        let stepped = loop {
            match running.run_until(1000 * PS_PER_MS, 1) {
                Outcome::Budget => {}
                outcome => break outcome,
            }
        };
        assert_eq!(running.skipped, 0);
        assert_eq!(stepped, outcome);
        assert_eq!((running.time, running.retired, &running.cpu), (skipping.time, skipping.retired, &skipping.cpu));

        // Stopped anywhere in the middle, it is where running it is.
        for ps in [1_000_000, 77_777_777, 150_000_001] {
            let (mut skipping, mut running) = (counted_wait(compare), counted_wait(compare));
            skipping.run_until(ps, u64::MAX);
            while running.time < ps {
                running.run_until(ps, 1);
            }
            assert_eq!((running.time, running.retired, &running.cpu), (skipping.time, skipping.retired, &skipping.cpu), "at {ps} ps");
        }
    }
}

#[test]
fn a_wait_on_the_cycle_counter_of_another_shape_is_run() {
    // cmp r3, r1: over the limit, not under it.
    let mut m = counted_wait(&[0x428B]);
    m.run_until(PS_PER_MS, u64::MAX);
    assert_eq!(m.skipped, 0);
}
