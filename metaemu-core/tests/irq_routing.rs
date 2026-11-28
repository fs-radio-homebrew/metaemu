use metaemu_core::peripherals::{Peripheral, SystemIrqController};

fn threads() -> Vec<metaemu_core::ThreadContext> {
    (0..4).map(|_| metaemu_core::ThreadContext { running: true, ..Default::default() }).collect()
}

// Sequence written by the 0037 IRQ_ATTACH for IRQ 37: HWVEC (bank 1) = 4,
// enable bit 5 at 0x04820038. Trigger 4 is the external trigger of thread 0.
#[test]
fn irq_attach_sequence_from_0037_routes_to_thread0_trigger4() {
    let mut irq = SystemIrqController::new();
    irq.write32(0x0482_1728, 4).unwrap();
    irq.write32(0x0482_0038, 1 << 5).unwrap();
    assert_eq!(irq.read32(0x0482_1728).unwrap(), 4);
    irq.trigger(37);
    let mut t = threads();
    assert_eq!(irq.deliver(&mut t), 1);
    assert_eq!(t[0].regs.tr[2], 1 << 4);
}

// Trigger 6 belongs to hardware thread 2 (T2 unmasks TXMASKI bit 6).
#[test]
fn trigger_number_selects_hardware_thread() {
    let mut irq = SystemIrqController::new();
    irq.write32(0x0482_2788, 6).unwrap(); // IRQ 81 = bank 2, index 17
    irq.write32(0x0482_0040, 1 << 17).unwrap();
    irq.trigger(81);
    let mut t = threads();
    assert_eq!(irq.deliver(&mut t), 1);
    assert_eq!(t[2].regs.tr[2], 1 << 6);
    assert_eq!(t[0].regs.tr[2], 0);
}

// Disabled or unrouted sources are not delivered; pending is write-1-to-clear.
#[test]
fn disabled_irq_is_not_delivered_and_ack_clears() {
    let mut irq = SystemIrqController::new();
    irq.write32(0x0482_0748, 4).unwrap(); // IRQ 9
    irq.trigger(9);
    let mut t = threads();
    assert_eq!(irq.deliver(&mut t), 0);
    assert_ne!(irq.read32(0x0482_0010).unwrap() & (1 << 9), 0);
    irq.set_level(9, false);
    irq.write32(0x0482_0010, 1 << 9).unwrap();
    assert_eq!(irq.read32(0x0482_0010).unwrap() & (1 << 9), 0);
}

// FSB engine: inject queues data, sets RX-pending, raises the IRQ; reads drain
// the FIFO; the status pending bit tracks the FIFO.
#[test]
fn fsb_inject_sets_pending_and_raises_irq() {
    use std::sync::{Arc, Mutex};
    use metaemu_core::peripherals::{FsbEngine, SystemIrqController, FSB_RX_PENDING};
    let irq = Arc::new(Mutex::new(SystemIrqController::new()));
    irq.lock().unwrap().write32(0x0482_1728, 4).unwrap();   // route IRQ 37 -> trigger 4
    irq.lock().unwrap().write32(0x0482_0038, 1 << 5).unwrap(); // enable IRQ 37
    let mut fsb = FsbEngine::new(irq.clone());

    assert_eq!(fsb.read32(0x0200_100C).unwrap() & FSB_RX_PENDING, 0);
    fsb.inject(0, 37, &[0xAA, 0xBB]);
    assert_ne!(fsb.read32(0x0200_100C).unwrap() & FSB_RX_PENDING, 0);

    // The IRQ is now pending for delivery.
    let mut t: Vec<metaemu_core::ThreadContext> =
        (0..4).map(|_| metaemu_core::ThreadContext { running: true, ..Default::default() }).collect();
    assert_eq!(irq.lock().unwrap().deliver(&mut t), 1);
    assert_eq!(t[0].regs.tr[2], 1 << 4);

    // Reads drain the FIFO; pending clears when empty.
    assert_eq!(fsb.read32(0x0200_1000).unwrap(), 0xAA);
    assert_eq!(fsb.read32(0x0200_1000).unwrap(), 0xBB);
    assert_eq!(fsb.read32(0x0200_100C).unwrap() & FSB_RX_PENDING, 0);
    assert_eq!(fsb.pending().len(), 0);
}

// FSB wire decoding (from the SDK commit b428747): type/stream/len from the
// header word + 3 payload words, and the full 0xB065D2C0 type table.
#[test]
fn fsb_msg_decode_and_type_names() {
    use metaemu_core::peripherals::{FsbMsg, fsb_type_name};
    let hdr: u32 = 0x0004_0014; // type 0x14, stream 0, len 4
    let m = FsbMsg::decode(hdr, 0x11223344, 0x55667788, 0x99aabbcc);
    assert_eq!(m.wire_type, 0x14);
    assert_eq!(m.stream, 0);
    assert_eq!(m.len, 4);
    assert_eq!(&m.payload[0..4], &[0x44, 0x33, 0x22, 0x11]);
    assert_eq!(m.name(), "FSB_TYPE_DATA_PCM");
    assert_eq!(fsb_type_name(0x14), "FSB_TYPE_DATA_PCM");
    assert_eq!(fsb_type_name(0x21), "FSB_TYPE_DATA_MP4");
    assert_eq!(fsb_type_name(0x84), "FSB_TYPE_CMD_END");
    assert_eq!(fsb_type_name(0x86), "FSB_TYPE_CMD_STREAM_PARAMS");
    assert_eq!(fsb_type_name(0x00), "FSB_TYPE_INVALID");
    assert_eq!(fsb_type_name(0x99), "FSB_TYPE_UNKNOWN");
}
