/**
 * Right-hand `專案記憶` side panel for an in-project conversation (mounted inside
 * `ConversationSidePanel` / `ExplorerFrame`, lazy-loaded to keep the initial chunk small).
 * Uses `MarkdownRenderer` for MEMORY.md / AGENTS.md and `ProjectUploadManager` (tus resumable uploads).
 */
import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Linking, Platform, Pressable, Text, TextInput, View } from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { router, type Href } from "expo-router";
import {
  Check,
  Download,
  ExternalLink,
  FileText,
  Pause,
  Pencil,
  Play,
  Trash2,
  Upload,
  X,
} from "lucide-react-native";
import { MarkdownRenderer } from "@/components/markdown/lazy-renderer";
import { density } from "@/styles/density";
import type { Theme } from "@/styles/theme";
import { closeSidePanel, SidePanelPage } from "@/yyc/side-panel";
import {
  deleteProjectFile,
  listProjectFiles,
  projectFileRawUrl,
  projectTusEndpoint,
  readProjectTextFile,
  writeProjectTextFile,
  type ProjectFileEntry,
} from "./projects-api";
import { useProjectsStore } from "./projects-store";
import { ProjectUploadManager, type ProjectUploadItem } from "./project-upload-queue";

const ThemedPencil = withUnistyles(Pencil);
const ThemedCheck = withUnistyles(Check);
const ThemedX = withUnistyles(X);
const ThemedUpload = withUnistyles(Upload);
const ThemedFileText = withUnistyles(FileText);
const ThemedDownload = withUnistyles(Download);
const ThemedTrash2 = withUnistyles(Trash2);
const ThemedExternalLink = withUnistyles(ExternalLink);
const ThemedPause = withUnistyles(Pause);
const ThemedPlay = withUnistyles(Play);

const mutedColor = (theme: Theme) => ({ color: theme.colors.foregroundMuted });
const fgColor = (theme: Theme) => ({ color: theme.colors.foreground });
const dangerColor = (theme: Theme) => ({ color: theme.colors.statusDanger });

type DocTab = "MEMORY.md" | "AGENTS.md";

function formatBytes(size: number | null): string {
  if (size == null || size < 0) return "";
  if (size < 1024) return `${size} B`;
  if (size < 1024 * 1024) return `${(size / 1024).toFixed(1)} KB`;
  if (size < 1024 * 1024 * 1024) return `${(size / (1024 * 1024)).toFixed(1)} MB`;
  return `${(size / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export function ProjectSidePanel({
  sessionId,
  projectId,
  compact,
}: {
  sessionId: string | null;
  projectId: string | null;
  compact: boolean;
}) {
  const project = useProjectsStore((s) =>
    projectId ? s.projects.find((p) => p.id === projectId) ?? null : null,
  );
  const memoryRevision = useProjectsStore((s) => s.memoryRevision);

  const [tab, setTab] = useState<DocTab>("MEMORY.md");
  const [memoryText, setMemoryText] = useState<string>("");
  const [agentsText, setAgentsText] = useState<string>("");
  const [files, setFiles] = useState<ProjectFileEntry[]>([]);
  const [loading, setLoading] = useState(false);
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState("");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [uploadItems, setUploadItems] = useState<ProjectUploadItem[]>([]);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const uploadManagerRef = useRef<ProjectUploadManager | null>(null);

  const loadAll = useCallback(async () => {
    if (!projectId) return;
    setLoading(true);
    setError(null);
    try {
      const listing = await listProjectFiles(projectId);
      const hasMemory = listing.entries.some((e) => e.name === "MEMORY.md" && e.type === "file");
      const hasAgents = listing.entries.some((e) => e.name === "AGENTS.md" && e.type === "file");
      const [mem, agents] = await Promise.all([
        hasMemory ? readProjectTextFile(projectId, "MEMORY.md") : Promise.resolve(null),
        hasAgents ? readProjectTextFile(projectId, "AGENTS.md") : Promise.resolve(null),
      ]);
      setMemoryText(mem ?? "");
      setAgentsText(agents ?? "");
      setFiles(listing.entries);
    } catch (e) {
      setError(e instanceof Error ? e.message : "未能載入專案資料");
    } finally {
      setLoading(false);
    }
  }, [projectId]);

  useEffect(() => {
    void loadAll();
  }, [loadAll, memoryRevision]);

  useEffect(() => {
    if (!projectId) return;
    const mgr = new ProjectUploadManager({
      projectId,
      endpoint: projectTusEndpoint(projectId),
      onChange: (items) => setUploadItems(items),
      onFileCompleted: () => {
        void loadAll();
      },
    });
    uploadManagerRef.current = mgr;
    setUploadItems([]);
    if (Platform.OS === "web" && typeof window !== "undefined") {
      const onOffline = () => void mgr.handleOffline();
      const onOnline = () => mgr.handleOnline();
      window.addEventListener("offline", onOffline);
      window.addEventListener("online", onOnline);
      return () => {
        window.removeEventListener("offline", onOffline);
        window.removeEventListener("online", onOnline);
      };
    }
    return undefined;
  }, [loadAll, projectId]);

  const activeText = tab === "MEMORY.md" ? memoryText : agentsText;
  const visibleFiles = useMemo(
    () => files.filter((f) => f.name !== "MEMORY.md" && f.name !== "AGENTS.md"),
    [files],
  );
  const activeUploads = useMemo(
    () => uploadItems.filter((item) => item.status !== "done"),
    [uploadItems],
  );

  const startEdit = () => {
    setDraft(activeText);
    setEditing(true);
    setError(null);
  };

  const cancelEdit = () => {
    setEditing(false);
    setDraft("");
  };

  const saveEdit = async () => {
    if (!projectId) return;
    setSaving(true);
    setError(null);
    try {
      await writeProjectTextFile(projectId, tab, draft);
      if (tab === "MEMORY.md") setMemoryText(draft);
      else setAgentsText(draft);
      setEditing(false);
      await loadAll();
    } catch (e) {
      setError(e instanceof Error ? e.message : "儲存失敗");
    } finally {
      setSaving(false);
    }
  };

  const handleWebFileChange = (event: React.ChangeEvent<HTMLInputElement>) => {
    const selected = Array.from(event.target.files ?? []);
    event.target.value = "";
    if (selected.length === 0 || !uploadManagerRef.current) return;
    setError(null);
    for (const file of selected) {
      uploadManagerRef.current.enqueue(file, file.name);
    }
  };

  const handleDeleteFile = async (name: string) => {
    if (!projectId) return;
    setError(null);
    try {
      await deleteProjectFile(projectId, name);
      setFiles((prev) => prev.filter((f) => f.name !== name));
    } catch (e) {
      setError(e instanceof Error ? e.message : "刪除失敗");
    }
  };

  if (!sessionId || !projectId) return null;

  return (
    <SidePanelPage
      id="project"
      title={project?.name ? `${project.name} · 記憶` : "專案記憶"}
      compact={compact}
      closeLabel="關閉"
    >
      <View style={styles.root}>
        <Pressable
          testID="project-panel-open-home"
          accessibilityRole="button"
          onPress={() => {
            closeSidePanel();
            router.push(`/projects/${encodeURIComponent(projectId)}` as Href);
          }}
          style={({ pressed }) => [styles.openHomeBtn, pressed && styles.pressed]}
        >
          <ThemedExternalLink size={14} uniProps={mutedColor} />
          <Text style={styles.openHomeText}>開啟完整專案頁</Text>
        </Pressable>

        {error ? <Text style={styles.errorText}>{error}</Text> : null}

        <View style={styles.tabs}>
          <Pressable
            testID="project-panel-tab-memory"
            accessibilityRole="button"
            onPress={() => {
              setTab("MEMORY.md");
              setEditing(false);
            }}
            style={[styles.tabBtn, tab === "MEMORY.md" && styles.tabBtnActive]}
          >
            <Text style={[styles.tabText, tab === "MEMORY.md" && styles.tabTextActive]}>
              AI 記憶
            </Text>
          </Pressable>
          <Pressable
            testID="project-panel-tab-agents"
            accessibilityRole="button"
            onPress={() => {
              setTab("AGENTS.md");
              setEditing(false);
            }}
            style={[styles.tabBtn, tab === "AGENTS.md" && styles.tabBtnActive]}
          >
            <Text style={[styles.tabText, tab === "AGENTS.md" && styles.tabTextActive]}>
              專案指示
            </Text>
          </Pressable>
        </View>

        <View style={styles.card}>
          <View style={styles.cardHeader}>
            <Text style={styles.cardHeading}>
              {tab === "MEMORY.md" ? "AI 記憶 (MEMORY.md)" : "專案指示 (AGENTS.md)"}
            </Text>
            {editing ? (
              <View style={styles.actionRow}>
                <Pressable
                  testID="project-panel-cancel-edit"
                  accessibilityRole="button"
                  accessibilityLabel="取消編輯"
                  onPress={cancelEdit}
                  disabled={saving}
                  style={({ pressed }) => [styles.iconAction, pressed && styles.pressed]}
                >
                  <ThemedX size={15} uniProps={mutedColor} />
                </Pressable>
                <Pressable
                  testID="project-panel-save-edit"
                  accessibilityRole="button"
                  accessibilityLabel="儲存"
                  onPress={() => void saveEdit()}
                  disabled={saving}
                  style={({ pressed }) => [styles.saveAction, pressed && styles.pressed]}
                >
                  <ThemedCheck size={14} uniProps={fgColor} />
                  <Text style={styles.saveActionText}>{saving ? "儲存中…" : "儲存"}</Text>
                </Pressable>
              </View>
            ) : (
              <Pressable
                testID="project-panel-edit-doc"
                accessibilityRole="button"
                accessibilityLabel="編輯"
                onPress={startEdit}
                style={({ pressed }) => [styles.editBtn, pressed && styles.pressed]}
              >
                <ThemedPencil size={13} uniProps={mutedColor} />
                <Text style={styles.editBtnText}>編輯</Text>
              </Pressable>
            )}
          </View>

          {editing ? (
            <TextInput
              testID="project-panel-doc-input"
              multiline
              value={draft}
              onChangeText={setDraft}
              placeholder={
                tab === "MEMORY.md"
                  ? "記下此專案的重要背景、決定或偏好，每次新對話 AI 都會自動知道…"
                  : "寫下此專案的固定工作規則、語氣或格式要求…"
              }
              placeholderTextColor="#888"
              style={styles.editor}
              textAlignVertical="top"
            />
          ) : loading && !activeText ? (
            <Text style={styles.emptyText}>載入中…</Text>
          ) : activeText.trim().length > 0 ? (
            <MarkdownRenderer text={activeText} compact selectable />
          ) : (
            <Text style={styles.emptyText}>
              {tab === "MEMORY.md"
                ? "暫時未有記錄。喺對話中同 AI 講「記住呢件事」，或者按右上角手動輸入。"
                : "暫時未有專案指示。按右上角輸入每次新對話都要遵守嘅規則。"}
            </Text>
          )}
        </View>

        <View style={styles.card}>
          <View style={styles.cardHeader}>
            <Text style={styles.cardHeading}>專案檔案（{visibleFiles.length}）</Text>
            {Platform.OS === "web" ? (
              <>
                <input
                  ref={fileInputRef}
                  type="file"
                  multiple
                  style={{ display: "none" }}
                  onChange={handleWebFileChange}
                />
                <Pressable
                  testID="project-panel-upload"
                  accessibilityRole="button"
                  onPress={() => fileInputRef.current?.click()}
                  style={({ pressed }) => [styles.editBtn, pressed && styles.pressed]}
                >
                  <ThemedUpload size={13} uniProps={mutedColor} />
                  <Text style={styles.editBtnText}>上載</Text>
                </Pressable>
              </>
            ) : null}
          </View>

          {activeUploads.length > 0 ? (
            <View style={styles.fileList}>
              {activeUploads.map((item) => {
                const pct =
                  item.totalBytes > 0
                    ? Math.min(100, Math.round((item.uploadedBytes / item.totalBytes) * 100))
                    : 0;
                const canResume = item.status === "paused" || item.status === "error";
                return (
                  <View key={item.id} style={styles.uploadBox}>
                    <View style={styles.fileRow}>
                      <View style={styles.fileInfo}>
                        <Text style={styles.fileName} numberOfLines={1}>
                          {item.fileName}
                        </Text>
                        <Text style={styles.fileMeta}>
                          {pct}% · {formatBytes(item.uploadedBytes)} / {formatBytes(item.totalBytes)}
                        </Text>
                      </View>
                      <Pressable
                        accessibilityRole="button"
                        onPress={() => {
                          if (canResume) uploadManagerRef.current?.resume(item.id);
                          else void uploadManagerRef.current?.pause(item.id);
                        }}
                        style={({ pressed }) => [styles.iconAction, pressed && styles.pressed]}
                      >
                        {canResume ? (
                          <ThemedPlay size={13} uniProps={fgColor} />
                        ) : (
                          <ThemedPause size={13} uniProps={mutedColor} />
                        )}
                      </Pressable>
                      <Pressable
                        accessibilityRole="button"
                        onPress={() => void uploadManagerRef.current?.cancel(item.id)}
                        style={({ pressed }) => [styles.iconAction, pressed && styles.pressed]}
                      >
                        <ThemedX size={13} uniProps={dangerColor} />
                      </Pressable>
                    </View>
                    <View style={styles.progressTrack}>
                      <View style={[styles.progressFill, { width: `${pct}%` }]} />
                    </View>
                  </View>
                );
              })}
            </View>
          ) : null}

          {visibleFiles.length === 0 && activeUploads.length === 0 ? (
            <Text style={styles.emptyText}>
              未有共用檔案。上載之後，呢個專案入面所有對話嘅 AI 都可以直接讀取。
            </Text>
          ) : visibleFiles.length > 0 ? (
            <View style={styles.fileList}>
              {visibleFiles.map((entry) => (
                <View key={entry.name} style={styles.fileRow}>
                  <ThemedFileText size={15} uniProps={mutedColor} />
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
                      testID={`project-panel-download-${entry.name}`}
                      accessibilityRole="button"
                      accessibilityLabel={`下載 ${entry.name}`}
                      onPress={() => {
                        const url = projectFileRawUrl(projectId, entry.name, false);
                        if (Platform.OS === "web" && typeof window !== "undefined") {
                          window.open(url, "_blank", "noopener,noreferrer");
                        } else {
                          void Linking.openURL(url);
                        }
                      }}
                      style={({ pressed }) => [styles.iconAction, pressed && styles.pressed]}
                    >
                      <ThemedDownload size={14} uniProps={mutedColor} />
                    </Pressable>
                  ) : null}
                  {entry.type === "file" ? (
                    <Pressable
                      testID={`project-panel-delete-${entry.name}`}
                      accessibilityRole="button"
                      accessibilityLabel={`刪除 ${entry.name}`}
                      onPress={() => void handleDeleteFile(entry.name)}
                      style={({ pressed }) => [styles.iconAction, pressed && styles.pressed]}
                    >
                      <ThemedTrash2 size={14} uniProps={mutedColor} />
                    </Pressable>
                  ) : null}
                </View>
              ))}
            </View>
          ) : null}
        </View>
      </View>
    </SidePanelPage>
  );
}

const styles = StyleSheet.create((theme) => ({
  root: {
    paddingHorizontal: theme.spacing[3],
    paddingTop: theme.spacing[2],
    gap: theme.spacing[3],
  },
  openHomeBtn: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "center",
    gap: theme.spacing[1.5],
    minHeight: density.rowHeight,
    borderRadius: theme.borderRadius.lg,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface1,
  },
  openHomeText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.medium,
  },
  errorText: {
    color: theme.colors.statusDanger,
    fontSize: theme.fontSize.sm,
  },
  tabs: {
    flexDirection: "row",
    gap: theme.spacing[1.5],
    padding: 3,
    borderRadius: theme.borderRadius.lg,
    backgroundColor: theme.colors.surface2,
  },
  tabBtn: {
    flex: 1,
    minHeight: { xs: 44, md: 30 },
    alignItems: "center",
    justifyContent: "center",
    borderRadius: theme.borderRadius.md,
  },
  tabBtnActive: {
    backgroundColor: theme.colors.surface0,
  },
  tabText: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.medium,
  },
  tabTextActive: {
    color: theme.colors.foreground,
    fontWeight: theme.fontWeight.semibold,
  },
  card: {
    borderRadius: theme.borderRadius.lg,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface1,
    padding: theme.spacing[3],
    gap: theme.spacing[3],
  },
  cardHeader: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    gap: theme.spacing[2],
  },
  cardHeading: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.semibold,
    flexShrink: 1,
  },
  actionRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[1],
  },
  editBtn: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[1],
    minHeight: { xs: 44, md: 30 },
    paddingHorizontal: theme.spacing[2],
    borderRadius: theme.borderRadius.md,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface0,
  },
  editBtnText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
  },
  saveAction: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[1],
    minHeight: { xs: 44, md: 30 },
    paddingHorizontal: theme.spacing[2],
    borderRadius: theme.borderRadius.md,
    backgroundColor: theme.colors.surface3,
  },
  saveActionText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.semibold,
  },
  iconAction: {
    width: density.iconButton,
    height: density.iconButton,
    alignItems: "center",
    justifyContent: "center",
    borderRadius: theme.borderRadius.md,
  },
  pressed: {
    opacity: 0.75,
  },
  emptyText: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
    lineHeight: 20,
  },
  editor: {
    minHeight: 140,
    maxHeight: 320,
    padding: theme.spacing[3],
    borderRadius: theme.borderRadius.md,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface0,
    color: theme.colors.foreground,
    fontSize: theme.fontSize.content,
    lineHeight: 21,
  },
  fileList: {
    gap: theme.spacing[1.5],
  },
  uploadBox: {
    gap: theme.spacing[1.5],
    padding: theme.spacing[2],
    borderRadius: theme.borderRadius.md,
    backgroundColor: theme.colors.surface0,
    borderWidth: 1,
    borderColor: theme.colors.border,
  },
  progressTrack: {
    height: 5,
    borderRadius: theme.borderRadius.full,
    backgroundColor: theme.colors.surface2,
    overflow: "hidden",
  },
  progressFill: {
    height: "100%",
    borderRadius: theme.borderRadius.full,
    backgroundColor: theme.colors.foreground,
  },
  fileRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    paddingVertical: theme.spacing[1],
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
}));
