- [ ] Implement an SDL interface matching the radio.
- [ ] Add a command-line option and/or automatic radio detection and interface rendering.
- [ ] Add automatic detection of radio model to spply skin and peripherials interface rendering.
- [ ] Use the screenshot and 0037 manual in `doc/roberts_istream2/` to create the first UI.
- [ ] Create a shell script to build the Windows binary.
- [ ] Create a shell script to build the Linux binary.
- [ ] Translate all Markdown files and source-code comments to English.

## Interrupt controller and boot diagnosis

- [x] Model the 0037 system interrupt controller (`0x04820000`), including
      pending/level/enable/vector registers and IRQ n -> META trigger 4+n.
- [x] Identify the attached IRQs in 0037: 5, 33, 34, 60, 8 and 72.
      IRQ 33/34 handlers access the MCP controller at `0x02001000`.
- [ ] Verify why the self-test IRQ does not unblock MEOS. Capture the target
      thread PC/TXSTAT/TXPOLL before and after delivery; check whether the
      thread is enabled and whether a higher-priority trigger is active.
- [ ] Identify the devices behind IRQ 5, 8, 60 and 72 from their handlers.
      IRQ 37 and 81 are not attached by this 0037 image.
- [ ] Implement the MCP controller protocol only after identifying its data
      format; do not synthesize serial or panel data to force boot.

## Other improvements
- [ ] implement route to audio output of windows / linux
- [ ] implement reading an mp3 to emulate radio fm/dab


- [ ] switch to a new git branch and try strict LLE (low level emulator) instead of HLE

- [ ] implement DFU boot mode just for fun


## Implementation of new core
- static analysis of core to extend the Architecture Technical Manual
- implementation into cpu.rs platform.rs

- [x] Small program to map button function to button surface and create the <nnnn>.json
      - open png
      - draw display surface
      - draw the button surface (rectangles/circle)
      - select surface to delete or assign function
      - save <nnnn>.json
      (`metaemu-skinmap`, see `metaemu/metaemu-skinmap/README.md`)

