use metaemu_core::peripherals::{Peripheral, SystemIrqController};

// IRQ n routes to META trigger 4+n on the selected thread. Level sources stay
// pending after acknowledge until the device releases the source.
#[test]
fn irq_routes_to_selected_meta_thread() {
    let mut irq = SystemIrqController::new();
    irq.write32(0x0482_0700 + 33 * 8, (1 << 16) | 37).unwrap();
    irq.write32(0x0482_0058, 1 << 1).unwrap();
    irq.write32(0x0482_0038, 1 << 1).unwrap();
    irq.trigger(33);
    let mut threads: Vec<metaemu_core::ThreadContext> =
        (0..4).map(|_| metaemu_core::ThreadContext { running: true, ..Default::default() }).collect();
    assert_eq!(irq.deliver(&mut threads), 1);
    assert_eq!(threads[1].regs.tr[1], 1u32 << 5);
    irq.write32(0x0482_0018, 1 << 1).unwrap();
    assert_ne!(irq.read32(0x0482_0018).unwrap() & (1 << 1), 0);
    irq.set_level(33, false);
    assert_eq!(irq.read32(0x0482_0018).unwrap() & (1 << 1), 0);
}