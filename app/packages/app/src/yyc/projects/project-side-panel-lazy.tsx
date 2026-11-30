import React, { Suspense } from "react";
import { ChunkErrorBoundary, LoadingFrame } from "@/components/loading-frame";
import { lazyWithRetry } from "@/utils/lazy-with-retry";

const LazyProjectSidePanel = lazyWithRetry(
  () => import("./project-side-panel"),
  (m) => m.ProjectSidePanel,
);

export function ProjectSidePanelLazy(props: {
  sessionId: string | null;
  projectId: string | null;
  compact: boolean;
}) {
  return (
    <ChunkErrorBoundary name="project-side-panel">
      <Suspense fallback={<LoadingFrame />}>
        <LazyProjectSidePanel {...props} />
      </Suspense>
    </ChunkErrorBoundary>
  );
}
