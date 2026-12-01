import { usePathname } from "expo-router";
import { useCallback, useEffect, useRef } from "react";

const NEW_WORKSPACE_PATHNAME = "/new";

export interface NewWorkspaceScreenPresence {
  isMounted: boolean;
  pathname: string;
  /** Route pathname this composer mounted on (defaults to `/new`). */
  expectedPathname?: string;
}

/**
 * Workspace creation blocks on a slow daemon RPC, so by the time it resolves the user may have
 * moved on. Both signals are needed: popping to a workspace unmounts the screen while its last
 * observed pathname stays unchanged, and pushing a route on top of it keeps it mounted underneath.
 * Works identically for `/new` and any host screen that embeds `NewWorkspaceScreen` (e.g. `/projects/[id]`).
 */
export function isNewWorkspaceScreenActive(input: NewWorkspaceScreenPresence): boolean {
  const expected = input.expectedPathname ?? NEW_WORKSPACE_PATHNAME;
  return input.isMounted && input.pathname === expected;
}

export function useNewWorkspaceScreenPresence(expectedPathname?: string): () => boolean {
  const pathname = usePathname();
  const pathnameRef = useRef(pathname);
  pathnameRef.current = pathname;
  // Capture the route this composer mounted on unless the caller pinned one explicitly.
  const expectedRef = useRef(expectedPathname ?? pathname);
  if (expectedPathname !== undefined) {
    expectedRef.current = expectedPathname;
  }
  const isMountedRef = useRef(true);

  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      isMountedRef.current = false;
    };
  }, []);

  return useCallback(
    () =>
      isNewWorkspaceScreenActive({
        isMounted: isMountedRef.current,
        pathname: pathnameRef.current,
        expectedPathname: expectedRef.current,
      }),
    [],
  );
}
