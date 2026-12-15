import { useEffect, useRef } from "react";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/**
 * Memory-leak-proof Tauri event hook:
 * - Stores handler in a ref so subscribing never re-registers on every render.
 * - Handles React 18/19 StrictMode double-mount race safely: if component unmounts
 *   before the async `listen(...)` promise resolves, immediately calls `unlisten()`.
 */
export function useTauriEvent<T>(eventName: string, handler: (payload: T) => void) {
  const handlerRef = useRef(handler);
  handlerRef.current = handler;

  useEffect(() => {
    let disposed = false;
    let unlistenFn: UnlistenFn | null = null;

    listen<T>(eventName, (event) => {
      if (!disposed) {
        handlerRef.current(event.payload);
      }
    })
      .then((fn) => {
        if (disposed) {
          fn();
        } else {
          unlistenFn = fn;
        }
      })
      .catch(() => {
        // Ignore outside Tauri runtime (e.g. plain Vite browser preview)
      });

    return () => {
      disposed = true;
      if (unlistenFn) {
        unlistenFn();
        unlistenFn = null;
      }
    };
  }, [eventName]);
}
