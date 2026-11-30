/**
 * Read-only Project Snapshot Share screen (`/p/[id]`, lazy-loaded via `screens/lazy-screens.tsx`).
 * Displays the frozen snapshot's instructions (`AGENTS.md`), AI memory (`MEMORY.md`), and shared files
 * (never any private conversations), with a one-click 「複製到我的專案」 button.
 */
import React, { useCallback, useEffect, useState } from "react";
import { Linking, Platform, Pressable, ScrollView, Text, View } from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { router, useLocalSearchParams, type Href } from "expo-router";
import { Copy, Download, FileText, Folder } from "lucide-react-native";
import { CompactHeader } from "@/components/headers/compact-header";
import { ScreenHeader } from "@/components/headers/screen-header";
import { FloatingHeaderLayout } from "@/components/floating-header";
import { MarkdownRenderer } from "@/components/markdown/lazy-renderer";
import { TOUCH_TARGET } from "@/components/ui/control-geometry";
import { useIsCompactFormFactor } from "@/constants/layout";
import { useToast } from "@/contexts/toast-api-context";
import { density } from "@/styles/density";
import type { Theme } from "@/styles/theme";
import {
  copyProjectShare,
  getProjectShare,
  projectShareFileRawUrl,
  type ProjectShareView,
} from "./projects-api";
import { useProjectsStore } from "./projects-store";

const ThemedFolder = withUnistyles(Folder);
const ThemedCopy = withUnistyles(Copy);
const ThemedFileText = withUnistyles(FileText);
const ThemedDownload = withUnistyles(Download);

const mutedColor = (theme: Theme) => ({ color: theme.colors.foregroundMuted });
const fgColor = (theme: Theme) => ({ color: theme.colors.foreground });

function formatBytes(size: number | null): string {
  if (size == null || size < 0) return "";
  if (size < 1024) return `${size} B`;
  if (size < 1024 * 1024) return `${(size / 1024).toFixed(1)} KB`;
  return `${(size / (1024 * 1024)).toFixed(1)} MB`;
}

export function ProjectShareScreen() {
  const params = useLocalSearchParams<{ id?: string }>();
  const shareId = typeof params.id === "string" ? params.id : "";
  const compact = useIsCompactFormFactor();
  const toast = useToast();
  const upsertProject = useProjectsStore((s) => s.upsert);
  const setExpanded = useProjectsStore((s) => s.setExpanded);

  const [view, setView] = useState<ProjectShareView | null>(null);
  const [loading, setLoading] = useState(true);
  const [copying, setCopying] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!shareId) return;
    let alive = true;
    setLoading(true);
    setError(null);
    void getProjectShare(shareId)
      .then((res) => {
        if (alive) setView(res);
      })
      .catch((e) => {
        if (alive) setError(e instanceof Error ? e.message : "找不到此專案分享連結，可能已被撤銷。");
      })
      .finally(() => {
        if (alive) setLoading(false);
      });
    return () => {
      alive = false;
    };
  }, [shareId]);

  const handleCopyToMyProjects = useCallback(async () => {
    if (!shareId || copying) return;
    setCopying(true);
    setError(null);
    try {
      const created = await copyProjectShare(shareId);
      upsertProject(created);
      setExpanded(created.id, true);
      toast.show(`已複製專案「${created.name}」`);
      router.replace(`/projects/${encodeURIComponent(created.id)}` as Href);
    } catch (e) {
      setError(e instanceof Error ? e.message : "無法複製專案");
    } finally {
      setCopying(false);
    }
  }, [copying, setExpanded, shareId, toast, upsertProject]);

  const title = view?.name ?? "分享專案";
  const visibleFiles = (view?.files ?? []).filter(
    (f) => f.name !== "MEMORY.md" && f.name !== "AGENTS.md",
  );

  const header = compact ? (
    <CompactHeader navigation="menu" title={title} titleTestID="project-share-title" />
  ) : (
    <ScreenHeader
      framed
      left={
        <View style={styles.headerLeft}>
          <ThemedFolder size={17} uniProps={mutedColor} />
          <Text style={styles.headerTitle} numberOfLines={1} testID="project-share-title">
            {title}
          </Text>
        </View>
      }
      right={
        view ? (
          <Pressable
            testID="project-share-copy-btn"
            accessibilityRole="button"
            disabled={copying}
            onPress={() => void handleCopyToMyProjects()}
            style={({ pressed }) => [styles.primaryBtn, pressed && styles.pressed]}
          >
            <ThemedCopy size={14} uniProps={fgColor} />
            <Text style={styles.primaryBtnText}>
              {copying ? "複製中…" : "複製到我的專案"}
            </Text>
          </Pressable>
        ) : null
      }
    />
  );

  return (
    <View style={styles.screen} testID="project-share-screen">
      <FloatingHeaderLayout header={header} floating={compact}>
        {(topOverlayInset) => (
          <ScrollView
            style={styles.scroll}
            contentContainerStyle={[styles.content, { paddingTop: topOverlayInset + 24 }]}
          >
            <View style={styles.container}>
              {loading ? (
                <Text style={styles.mutedText}>載入分享專案中…</Text>
              ) : error ? (
                <View style={styles.card}>
                  <Text style={styles.errorText}>{error}</Text>
                </View>
              ) : view ? (
                <>
                  <View style={styles.heroRow}>
                    <View style={styles.heroText}>
                      <Text style={styles.heroTitle}>{view.name}</Text>
                      <Text style={styles.heroSub}>
                        由 {view.ownerName} 分享的唯讀快照 ·{" "}
                        {new Date(view.createdAt).toLocaleString()} · 不含私人對話
                      </Text>
                    </View>
                    {compact ? (
                      <Pressable
                        testID="project-share-copy-btn-mobile"
                        accessibilityRole="button"
                        disabled={copying}
                        onPress={() => void handleCopyToMyProjects()}
                        style={({ pressed }) => [styles.primaryBtn, pressed && styles.pressed]}
                      >
                        <ThemedCopy size={14} uniProps={fgColor} />
                        <Text style={styles.primaryBtnText}>
                          {copying ? "複製中…" : "複製到我的專案"}
                        </Text>
                      </Pressable>
                    ) : null}
                  </View>

                  {view.instructions?.trim() ? (
                    <View style={styles.card} testID="project-share-instructions">
                      <Text style={styles.cardTitle}>專案指示 (AGENTS.md)</Text>
                      <MarkdownRenderer text={view.instructions} selectable />
                    </View>
                  ) : null}

                  {view.memory?.trim() ? (
                    <View style={styles.card} testID="project-share-memory">
                      <Text style={styles.cardTitle}>AI 記憶 (MEMORY.md)</Text>
                      <MarkdownRenderer text={view.memory} selectable />
                    </View>
                  ) : null}

                  <View style={styles.card} testID="project-share-files">
                    <Text style={styles.cardTitle}>共用檔案（{visibleFiles.length}）</Text>
                    {visibleFiles.length === 0 ? (
                      <Text style={styles.mutedText}>此專案快照未有額外檔案。</Text>
                    ) : (
                      <View style={styles.list}>
                        {visibleFiles.map((entry) => (
                          <View key={entry.name} style={styles.fileRow}>
                            <ThemedFileText size={16} uniProps={mutedColor} />
                            <View style={styles.fileInfo}>
                              <Text style={styles.fileName} numberOfLines={1}>
                                {entry.name}
                              </Text>
                              {entry.size != null ? (
                                <Text style={styles.fileMeta}>{formatBytes(entry.size)}</Text>
                              ) : null}
                            </View>
                            {entry.type === "file" ? (
                              <Pressable
                                testID={`project-share-download-${entry.name}`}
                                accessibilityRole="button"
                                accessibilityLabel={`下載 ${entry.name}`}
                                onPress={() => {
                                  const url = projectShareFileRawUrl(shareId, entry.name, false);
                                  if (Platform.OS === "web" && typeof window !== "undefined") {
                                    window.open(url, "_blank", "noopener,noreferrer");
                                  } else {
                                    void Linking.openURL(url);
                                  }
                                }}
                                style={({ pressed }) => [styles.iconBtn, pressed && styles.pressed]}
                              >
                                <ThemedDownload size={15} uniProps={mutedColor} />
                              </Pressable>
                            ) : null}
                          </View>
                        ))}
                      </View>
                    )}
                  </View>
                </>
              ) : null}
            </View>
          </ScrollView>
        )}
      </FloatingHeaderLayout>
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  screen: {
    flex: 1,
    backgroundColor: theme.colors.surface0,
  },
  scroll: {
    flex: 1,
  },
  content: {
    paddingHorizontal: theme.spacing[4],
    paddingBottom: theme.spacing[8],
    alignItems: "center",
  },
  container: {
    width: "100%",
    maxWidth: theme.contentMaxWidth,
    gap: theme.spacing[4],
  },
  headerLeft: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    flex: 1,
    minWidth: 0,
  },
  headerTitle: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.semibold,
    flexShrink: 1,
  },
  heroRow: {
    gap: theme.spacing[3],
  },
  heroText: {
    gap: theme.spacing[1],
  },
  heroTitle: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize["2xl"],
    fontWeight: theme.fontWeight.semibold,
  },
  heroSub: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
    lineHeight: 20,
  },
  primaryBtn: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "center",
    gap: theme.spacing[1.5],
    minHeight: { xs: TOUCH_TARGET, md: 34 },
    paddingHorizontal: theme.spacing[3],
    borderRadius: theme.borderRadius.lg,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface2,
  },
  primaryBtnText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.medium,
  },
  card: {
    borderRadius: theme.borderRadius.xl,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface1,
    padding: theme.spacing[4],
    gap: theme.spacing[3],
  },
  cardTitle: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.semibold,
  },
  mutedText: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.content,
    lineHeight: 22,
  },
  errorText: {
    color: theme.colors.statusDanger,
    fontSize: theme.fontSize.base,
  },
  list: {
    gap: theme.spacing[2],
  },
  fileRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    minHeight: density.rowHeight,
    paddingHorizontal: theme.spacing[3],
    paddingVertical: theme.spacing[1.5],
    borderRadius: theme.borderRadius.lg,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface0,
  },
  fileInfo: {
    flex: 1,
    minWidth: 0,
  },
  fileName: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.medium,
  },
  fileMeta: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  iconBtn: {
    width: density.iconButton,
    height: density.iconButton,
    alignItems: "center",
    justifyContent: "center",
    borderRadius: theme.borderRadius.md,
  },
  pressed: {
    opacity: 0.72,
  },
}));
