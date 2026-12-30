/** Replay output can contain queries. It must never act as fresh user input. */
export class TerminalReplay {
  acceptingInput = true;
  private generation = 0;
  constructor(private readonly term: {
    reset(): void;
    write(data: string | Uint8Array, callback?: () => void): void;
    options: { disableStdin?: boolean };
  }) {}
  begin(): void {
    this.generation++;
    this.acceptingInput = false;
    this.term.options.disableStdin = true;
    this.term.reset();
  }
  end(onParsed?: () => void): void {
    const generation = this.generation;
    // xterm parses writes asynchronously: a WebSocket end marker alone is
    // insufficient. Wait until the last replay byte has actually been parsed.
    // A size message can synchronously flush the queue. xterm's flushSync
    // treats "" as the end of the queue and drops its callback. An empty
    // byte array survives that flush without adding any terminal data.
    this.term.write(new Uint8Array(0), () => {
      if (generation !== this.generation) return;
      this.acceptingInput = true;
      this.term.options.disableStdin = false;
      onParsed?.();
    });
  }
}
