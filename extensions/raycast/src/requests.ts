// Each React effect owns one request. Cleanup covers typing, changing filters,
// closing a Peek and callbacks that raced with process termination.
export function request<T>(
  load: (signal: AbortSignal) => Promise<T>,
  ready: (result: T) => void,
  failed: (message: string) => void,
  delay = 0,
) {
  const controller = new AbortController();
  const { signal } = controller;
  async function start() {
    try {
      const result = await load(signal);
      if (!signal.aborted) ready(result);
    } catch (error) {
      if (!signal.aborted) failed(error instanceof Error ? error.message : String(error));
    }
  }
  const timer = delay ? setTimeout(start, delay) : undefined;
  if (!delay) void start();
  return () => {
    clearTimeout(timer);
    controller.abort();
  };
}
