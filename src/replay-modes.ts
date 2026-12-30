/**
 * Input modes at the *start* of the retained PTY history. Advance only on
 * eviction. Replaying the remaining bytes can then change these modes again,
 * including leaving the alternate screen and returning to a normal shell.
 */
export class ReplayModes {
  private screen = 0;
  private tracking = 0;
  private encoding = 0;
  private partial = "";

  discard(bytes: Uint8Array) {
    // A control sequence can straddle any number of PTY writes, including
    // the replay boundary. Keep only a bounded ESC [ ? digits ; prefix.
    for (let i = 0; i < bytes.length; i++) {
      if (!this.partial) {
        i = bytes.indexOf(0x1b, i);
        if (i < 0) break;
      }
      const b = bytes[i];
      if (b === 0x1b) {
        this.partial = "\x1b";
      } else if (this.partial === "\x1b") {
        if (b === 0x63) this.screen = this.tracking = this.encoding = 0; // RIS
        this.partial = b === 0x5b ? "\x1b[" : "";
      } else if (this.partial === "\x1b[") {
        this.partial = b === 0x3f ? "\x1b[?" : "";
      } else if ((b >= 0x30 && b <= 0x39) || b === 0x3b) {
        this.partial = this.partial.length < 128 ? this.partial + String.fromCharCode(b) : "";
      } else {
        if (b === 0x68 || b === 0x6c) { // DECSET / DECRST
          for (const param of this.partial.slice(3).split(";")) {
            const mode = Number(param);
            const value = b === 0x68 ? mode : 0;
            // xterm selects one protocol and one encoding. Resetting any
            // member resets its group, even if a different member was set.
            switch (mode) {
              case 47: case 1047: case 1049: this.screen = value; break;
              case 9: case 1000: case 1002: case 1003: this.tracking = value; break;
              case 1006: case 1016: this.encoding = value; break;
            }
          }
        }
        this.partial = "";
      }
    }
  }

  prefix(): string {
    const modes = [this.screen, this.tracking, this.encoding].filter(Boolean);
    return (modes.length ? "\x1b[?" + modes.join(";") + "h" : "") + this.partial;
  }
}
