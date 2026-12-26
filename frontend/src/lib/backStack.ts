type BackHandler = () => boolean | void;

const stack: BackHandler[] = [];

export function registerBackHandler(fn: BackHandler): () => void {
  stack.push(fn);
  return () => {
    const idx = stack.lastIndexOf(fn);
    if (idx !== -1) {
      stack.splice(idx, 1);
    }
  };
}

export function handleBackStack(): boolean {
  for (let i = stack.length - 1; i >= 0; i -= 1) {
    const handler = stack[i];
    const consumed = handler();
    if (consumed !== false) {
      return true;
    }
  }
  return false;
}
