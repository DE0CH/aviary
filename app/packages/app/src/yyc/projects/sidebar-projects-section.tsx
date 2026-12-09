/**
 * Option 1 expandable `專案` section in the left sidebar (rendered between `已置頂` and `對話`).
 * Matches normal sidebar row geometry (`SidebarSectionHeader`, `density.rowHeight`, `theme.fontSize.base`,
 * `SIDEBAR_ROW_LINE_HEIGHT`), with:
 * - Working `⋯` menu on every project folder (Rename / Share Project / Delete)
 * - Full `SidebarWorkspaceMenu` + right-click `SidebarWorkspaceContextMenu` on every nested project chat
 *   (Rename / Pin / Share / Delete)
 */
import React, { Suspense, useCallback, useEffect, useMemo, useState } from "react";
import { Pressable, Text, TextInput, View } from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { router, usePathname, type Href } from "expo-router";
import { useTranslation } from "react-i18next";
import {
  Check,
  ChevronDown,
  ChevronRight,
  Folder,
  FolderOpen,
  Lock,
  MoreHorizontal,
  Pencil,
  Plus,
  Share2,
  Trash2,
  X,
} from "lucide-react-native";
import { SidebarSectionHeader } from "@/components/sidebar/sidebar-section-header";
import { getSidebarRowBackdrop } from "@/components/sidebar/sidebar-row-backdrop";
import {
  SidebarWorkspaceContextMenu,
  SidebarWorkspaceMenu,
} from "@/components/sidebar/sidebar-workspace-menu";
import {
  resolveTrailingActionVisibility,
  SidebarWorkspaceRowContent,
  SidebarWorkspaceRowFrame,
  SidebarWorkspaceTrailingActionBase,
  SidebarWorkspaceTrailingActionOverlay,
  SidebarWorkspaceTrailingActionSlot,
  sidebarWorkspaceRowStyles,
  type SidebarWorkspaceTrailingPresentation,
} from "@/components/sidebar/sidebar-workspace-row-content";
import { useOpenKebabMenuVisibility } from "@/components/sidebar/use-open-kebab-menu-visibility";
import {
  SidebarWorkspaceTrailingContent,
  useSidebarWorkspaceTrailing,
  type SidebarWorkspaceTrailing,
} from "@/components/sidebar/workspace-trailing";
import type { SidebarSurfaceBackdrop } from "@/styles/surface-backdrop";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { WorkspaceRenameModal } from "@/components/workspace-rename-modal";
import { useIsCompactFormFactor } from "@/constants/layout";
import { isNative } from "@/constants/platform";
import { toWorktreeArchiveRisk } from "@/git/worktree-archive-warning";
import type { ToggleSidebarWorkspacePin } from "@/hooks/use-sidebar-workspace-pin";
import type { SidebarWorkspaceEntry } from "@/hooks/use-sidebar-workspaces-list";
import {
  openWorkspaceFromList,
  useShownWorkspaceSelection,
} from "@/stores/navigation-active-workspace-store";
import { density, densityIconBox, SIDEBAR_ROW_LINE_HEIGHT } from "@/styles/density";
import type { Theme } from "@/styles/theme";
import { confirmDialog } from "@/utils/confirm-dialog";
import { lazyWithRetry } from "@/utils/lazy-with-retry";
import { redirectIfArchivingActiveWorkspace } from "@/utils/sidebar-workspace-archive-redirect";
import { useWorkspaceArchive } from "@/workspace/use-workspace-archive";
import { useProjectsAvailable, useSharingAvailable } from "@/yyc/me";
import {
  buildDeleteProjectConfirm,
  shouldRedirectAfterProjectDelete,
} from "./project-lifecycle";
import type { YycProject } from "./projects-api";
import { useProjectsStore } from "./projects-store";

const LazyProjectShareSheet = lazyWithRetry(
  () => import("./project-share-sheet"),
  (m) => m.ProjectShareSheet,
);

const ThemedChevronDown = withUnistyles(ChevronDown);
const ThemedChevronRight = withUnistyles(ChevronRight);
const ThemedFolder = withUnistyles(Folder);
const ThemedFolderOpen = withUnistyles(FolderOpen);
const ThemedLock = withUnistyles(Lock);
const ThemedPlus = withUnistyles(Plus);
const ThemedMoreHorizontal = withUnistyles(MoreHorizontal);
const ThemedPencil = withUnistyles(Pencil);
const ThemedShare2 = withUnistyles(Share2);
const ThemedTrash2 = withUnistyles(Trash2);
const ThemedCheck = withUnistyles(Check);
const ThemedX = withUnistyles(X);

const mutedColor = (theme: Theme) => ({ color: theme.colors.foregroundMuted });
const fgColor = (theme: Theme) => ({ color: theme.colors.foreground });
const dangerColor = (theme: Theme) => ({ color: theme.colors.statusDanger });

export function SidebarProjectsSection({
  workspaceEntriesByKey,
  onWorkspacePress,
  supportsPinningByServerId,
  onToggleWorkspacePin,
}: {
  workspaceEntriesByKey: ReadonlyMap<string, SidebarWorkspaceEntry>;
  onWorkspacePress?: () => void;
  supportsPinningByServerId?: ReadonlyMap<string, boolean>;
  onToggleWorkspacePin?: ToggleSidebarWorkspacePin;
}) {
  const available = useProjectsAvailable();
  const sharingAvailable = useSharingAvailable();
  const isCompact = useIsCompactFormFactor();
  const isTouchPlatform = isNative || isCompact;

  const projects = useProjectsStore((s) => s.projects);
  const loaded = useProjectsStore((s) => s.loaded);
  const expandedIds = useProjectsStore((s) => s.expandedIds);
  const refresh = useProjectsStore((s) => s.refresh);
  const toggleExpanded = useProjectsStore((s) => s.toggleExpanded);
  const setExpanded = useProjectsStore((s) => s.setExpanded);
  const createProject = useProjectsStore((s) => s.create);
  const renameProject = useProjectsStore((s) => s.rename);
  const removeProject = useProjectsStore((s) => s.remove);

  const pathname = usePathname();
  const activeWorkspaceSelection = useShownWorkspaceSelection();

  const [creating, setCreating] = useState(false);
  const [newName, setNewName] = useState("");
  const [newIsolated, setNewIsolated] = useState(false);
  const [busyCreate, setBusyCreate] = useState(false);
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  const [sharingProject, setSharingProject] = useState<YycProject | null>(null);
  const [hoveredFolderId, setHoveredFolderId] = useState<string | null>(null);
  const [openFolderMenuId, setOpenFolderMenuId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (available && !loaded) {
      void refresh();
    }
  }, [available, loaded, refresh]);

  const chatsByProject = useMemo(() => {
    const map = new Map<string, SidebarWorkspaceEntry[]>();
    for (const entry of workspaceEntriesByKey.values()) {
      const pid = entry.aviaryProjectId;
      if (!pid) continue;
      let list = map.get(pid);
      if (!list) {
        list = [];
        map.set(pid, list);
      }
      list.push(entry);
    }
    for (const list of map.values()) {
      list.sort((a, b) => {
        const at = a.statusEnteredAt?.getTime() ?? 0;
        const bt = b.statusEnteredAt?.getTime() ?? 0;
        return bt - at;
      });
    }
    return map;
  }, [workspaceEntriesByKey]);

  // Auto-expand the folder containing the active conversation so staff always see where they are.
  useEffect(() => {
    if (!activeWorkspaceSelection) return;
    for (const entry of workspaceEntriesByKey.values()) {
      if (
        entry.serverId === activeWorkspaceSelection.serverId &&
        entry.workspaceId === activeWorkspaceSelection.workspaceId &&
        entry.aviaryProjectId
      ) {
        setExpanded(entry.aviaryProjectId, true);
        break;
      }
    }
  }, [activeWorkspaceSelection, setExpanded, workspaceEntriesByKey]);

  const activeProjectId = useMemo(() => {
    const m = /^\/projects\/([^/]+)/.exec(pathname ?? "");
    return m ? decodeURIComponent(m[1]) : null;
  }, [pathname]);

  const submitCreate = useCallback(async () => {
    const trimmed = newName.trim();
    if (!trimmed || busyCreate) return;
    setBusyCreate(true);
    setError(null);
    try {
      const created = await createProject(trimmed, { isolated: newIsolated });
      setNewName("");
      setNewIsolated(false);
      setCreating(false);
      onWorkspacePress?.();
      router.push(`/projects/${encodeURIComponent(created.id)}` as Href);
    } catch (e) {
      setError(e instanceof Error ? e.message : "無法建立專案");
    } finally {
      setBusyCreate(false);
    }
  }, [busyCreate, createProject, newIsolated, newName, onWorkspacePress]);

  const submitRename = useCallback(async () => {
    const trimmed = renameDraft.trim();
    if (!renamingId || !trimmed) {
      setRenamingId(null);
      return;
    }
    setError(null);
    try {
      await renameProject(renamingId, trimmed);
      setRenamingId(null);
    } catch (e) {
      setError(e instanceof Error ? e.message : "無法更改名稱");
    }
  }, [renameDraft, renameProject, renamingId]);

  const activeWorkspaceProjectId = useMemo(() => {
    if (!activeWorkspaceSelection) return null;
    for (const entry of workspaceEntriesByKey.values()) {
      if (
        entry.serverId === activeWorkspaceSelection.serverId &&
        entry.workspaceId === activeWorkspaceSelection.workspaceId
      ) {
        return entry.aviaryProjectId ?? null;
      }
    }
    return null;
  }, [activeWorkspaceSelection, workspaceEntriesByKey]);

  const handleDelete = useCallback(
    async (project: YycProject) => {
      const ok = await confirmDialog(buildDeleteProjectConfirm(project));
      if (!ok) return;
      setError(null);
      try {
        await removeProject(project.id);
        if (
          shouldRedirectAfterProjectDelete({
            deletedProjectId: project.id,
            pathname,
            activeWorkspaceProjectId,
          })
        ) {
          router.replace("/new" as Href);
        }
      } catch (e) {
        setError(e instanceof Error ? e.message : "無法刪除專案");
      }
    },
    [activeWorkspaceProjectId, pathname, removeProject],
  );

  if (!available) return null;

  return (
    <View style={styles.section} testID="sidebar-projects-section">
      <SidebarSectionHeader title="專案" testID="sidebar-projects-header">
        <Pressable
          testID="sidebar-projects-create-btn"
          accessibilityRole="button"
          accessibilityLabel="建立新專案"
          onPress={() => {
            setCreating((v) => !v);
            setError(null);
          }}
          style={({ hovered, pressed }) => [
            styles.headerAction,
            hovered && styles.iconBtnHovered,
            pressed && styles.pressed,
          ]}
        >
          <ThemedPlus size={14} uniProps={mutedColor} />
        </Pressable>
      </SidebarSectionHeader>

      {error ? <Text style={styles.errorText}>{error}</Text> : null}

      {creating ? (
        <View style={styles.inlineEditor} testID="sidebar-projects-create-form">
          <TextInput
            testID="sidebar-projects-create-input"
            value={newName}
            onChangeText={setNewName}
            placeholder="輸入專案名稱…"
            placeholderTextColor="#888"
            autoFocus
            onSubmitEditing={() => void submitCreate()}
            style={styles.inlineInput}
          />
          <Pressable
            testID="sidebar-projects-create-isolated"
            accessibilityRole="button"
            accessibilityLabel={newIsolated ? "獨立專項（已開啟）" : "獨立專項（未開啟）"}
            accessibilityState={{ selected: newIsolated }}
            onPress={() => setNewIsolated((v) => !v)}
            style={({ pressed }) => [
              styles.inlineBtn,
              newIsolated && styles.inlineBtnActive,
              pressed && styles.pressed,
            ]}
          >
            <ThemedLock size={13} uniProps={newIsolated ? fgColor : mutedColor} />
          </Pressable>
          <Pressable
            testID="sidebar-projects-create-submit"
            accessibilityRole="button"
            accessibilityLabel="確認建立"
            onPress={() => void submitCreate()}
            disabled={busyCreate || !newName.trim()}
            style={({ pressed }) => [styles.inlineBtn, pressed && styles.pressed]}
          >
            <ThemedCheck size={14} uniProps={fgColor} />
          </Pressable>
          <Pressable
            testID="sidebar-projects-create-cancel"
            accessibilityRole="button"
            accessibilityLabel="取消"
            onPress={() => {
              setCreating(false);
              setNewName("");
              setNewIsolated(false);
            }}
            style={({ pressed }) => [styles.inlineBtn, pressed && styles.pressed]}
          >
            <ThemedX size={14} uniProps={mutedColor} />
          </Pressable>
        </View>
      ) : null}

      {projects.length === 0 && !creating ? (
        <Pressable
          testID="sidebar-projects-empty-create"
          accessibilityRole="button"
          onPress={() => setCreating(true)}
          style={({ hovered, pressed }) => [
            styles.emptyRow,
            hovered && styles.rowHovered,
            pressed && styles.pressed,
          ]}
        >
          <Text style={styles.emptyText}>按 ＋ 建立第一個專案，共用檔案與記憶</Text>
        </Pressable>
      ) : null}

      {projects.map((project) => {
        const chats = chatsByProject.get(project.id) ?? [];
        const expanded = Boolean(expandedIds[project.id]);
        const selected = activeProjectId === project.id;
        const isRenaming = renamingId === project.id;
        const count = chats.length || project.conversationCount || 0;
        const menuOpen = openFolderMenuId === project.id;
        const showActions = isTouchPlatform || hoveredFolderId === project.id || menuOpen;

        if (isRenaming) {
          return (
            <View key={project.id} style={styles.inlineEditor}>
              <TextInput
                testID={`sidebar-project-rename-input-${project.id}`}
                value={renameDraft}
                onChangeText={setRenameDraft}
                autoFocus
                onSubmitEditing={() => void submitRename()}
                style={styles.inlineInput}
              />
              <Pressable
                accessibilityRole="button"
                accessibilityLabel="儲存名稱"
                onPress={() => void submitRename()}
                style={({ pressed }) => [styles.inlineBtn, pressed && styles.pressed]}
              >
                <ThemedCheck size={14} uniProps={fgColor} />
              </Pressable>
              <Pressable
                accessibilityRole="button"
                accessibilityLabel="取消改名"
                onPress={() => setRenamingId(null)}
                style={({ pressed }) => [styles.inlineBtn, pressed && styles.pressed]}
              >
                <ThemedX size={14} uniProps={mutedColor} />
              </Pressable>
            </View>
          );
        }

        return (
          <View key={project.id} style={styles.projectGroup}>
            <View
              style={[
                styles.folderRow,
                hoveredFolderId === project.id && !selected && styles.rowHovered,
                selected && styles.folderRowSelected,
              ]}
              testID={`sidebar-project-row-${project.id}`}
              onPointerEnter={() => setHoveredFolderId(project.id)}
              onPointerLeave={() =>
                setHoveredFolderId((cur) => (cur === project.id ? null : cur))
              }
            >
              <Pressable
                testID={`sidebar-project-toggle-${project.id}`}
                accessibilityRole="button"
                accessibilityLabel={expanded ? `摺疊 ${project.name}` : `展開 ${project.name}`}
                onPress={() => toggleExpanded(project.id)}
                style={({ pressed }) => [styles.chevronBtn, pressed && styles.pressed]}
              >
                {expanded ? (
                  <ThemedChevronDown size={14} uniProps={mutedColor} />
                ) : (
                  <ThemedChevronRight size={14} uniProps={mutedColor} />
                )}
              </Pressable>

              <Pressable
                testID={`sidebar-project-open-${project.id}`}
                accessibilityRole="button"
                accessibilityLabel={project.name}
                onPress={() => {
                  setExpanded(project.id, true);
                  onWorkspacePress?.();
                  router.push(`/projects/${encodeURIComponent(project.id)}` as Href);
                }}
                style={({ pressed }) => [styles.folderMain, pressed && styles.pressed]}
              >
                <View style={styles.folderIconSlot}>
                  {expanded ? (
                    <ThemedFolderOpen size={15} uniProps={selected ? fgColor : mutedColor} />
                  ) : (
                    <ThemedFolder size={15} uniProps={selected ? fgColor : mutedColor} />
                  )}
                </View>
                <Text
                  style={[
                    styles.folderName,
                    (selected || hoveredFolderId === project.id) && styles.folderNameActive,
                  ]}
                  numberOfLines={1}
                >
                  {project.name}
                </Text>
                {project.isolated ? (
                  <View style={styles.isolatedLock} testID={`sidebar-project-lock-${project.id}`}>
                    <ThemedLock size={12} uniProps={mutedColor} />
                  </View>
                ) : null}
              </Pressable>

              {!showActions && count > 0 ? (
                <Text style={styles.countBadge}>{count}</Text>
              ) : null}

              {showActions ? (
                <View style={styles.folderActions}>
                  <Pressable
                    testID={`sidebar-project-new-chat-${project.id}`}
                    accessibilityRole="button"
                    accessibilityLabel={`在 ${project.name} 開新對話`}
                    onPress={() => {
                      setExpanded(project.id, true);
                      onWorkspacePress?.();
                      router.push(`/new?aviaryProjectId=${encodeURIComponent(project.id)}` as Href);
                    }}
                    style={({ hovered, pressed }) => [
                      styles.trailingBtn,
                      hovered && styles.iconBtnHovered,
                      pressed && styles.pressed,
                    ]}
                  >
                    <ThemedPlus size={14} uniProps={mutedColor} />
                  </Pressable>

                  <DropdownMenu
                    open={menuOpen}
                    onOpenChange={(next) =>
                      setOpenFolderMenuId(next ? project.id : null)
                    }
                  >
                    <DropdownMenuTrigger
                      testID={`sidebar-project-menu-${project.id}`}
                      accessibilityRole="button"
                      accessibilityLabel={`${project.name} 選項`}
                      style={({ hovered, pressed }) => [
                        styles.trailingBtn,
                        hovered && styles.iconBtnHovered,
                        pressed && styles.pressed,
                      ]}
                    >
                      <ThemedMoreHorizontal size={14} uniProps={mutedColor} />
                    </DropdownMenuTrigger>
                    <DropdownMenuContent align="end">
                      <DropdownMenuItem
                        testID={`sidebar-project-rename-${project.id}`}
                        onSelect={() => {
                          setRenamingId(project.id);
                          setRenameDraft(project.name);
                        }}
                      >
                        <View style={styles.menuItemRow}>
                          <ThemedPencil size={14} uniProps={mutedColor} />
                          <Text style={styles.menuItemText}>重新命名</Text>
                        </View>
                      </DropdownMenuItem>
                      {sharingAvailable ? (
                        <DropdownMenuItem
                          testID={`sidebar-project-share-${project.id}`}
                          onSelect={() => setSharingProject(project)}
                        >
                          <View style={styles.menuItemRow}>
                            <ThemedShare2 size={14} uniProps={mutedColor} />
                            <Text style={styles.menuItemText}>分享專案</Text>
                          </View>
                        </DropdownMenuItem>
                      ) : null}
                      <DropdownMenuItem
                        testID={`sidebar-project-delete-${project.id}`}
                        onSelect={() => void handleDelete(project)}
                      >
                        <View style={styles.menuItemRow}>
                          <ThemedTrash2 size={14} uniProps={dangerColor} />
                          <Text style={styles.menuItemDanger}>刪除專案</Text>
                        </View>
                      </DropdownMenuItem>
                    </DropdownMenuContent>
                  </DropdownMenu>
                </View>
              ) : null}
            </View>

            {expanded ? (
              <View style={styles.nestedList}>
                {chats.length === 0 ? (
                  <Text style={styles.nestedEmpty}>未有對話</Text>
                ) : (
                  chats.map((chat) => {
                    const chatSelected =
                      activeWorkspaceSelection?.serverId === chat.serverId &&
                      activeWorkspaceSelection?.workspaceId === chat.workspaceId;
                    const canPin = Boolean(
                      onToggleWorkspacePin &&
                        supportsPinningByServerId?.get(chat.serverId) === true,
                    );
                    return (
                      <ProjectNestedChatRow
                        key={chat.workspaceKey}
                        workspace={chat}
                        selected={chatSelected}
                        canPin={canPin}
                        onToggleWorkspacePin={onToggleWorkspacePin}
                        onWorkspacePress={onWorkspacePress}
                      />
                    );
                  })
                )}
              </View>
            ) : null}
          </View>
        );
      })}

      {sharingProject ? (
        <Suspense fallback={null}>
          <LazyProjectShareSheet
            visible
            projectId={sharingProject.id}
            projectName={sharingProject.name}
            onClose={() => setSharingProject(null)}
          />
        </Suspense>
      ) : null}
    </View>
  );
}

function ProjectNestedChatRow({
  workspace,
  selected,
  canPin,
  onToggleWorkspacePin,
  onWorkspacePress,
}: {
  workspace: SidebarWorkspaceEntry;
  selected: boolean;
  canPin: boolean;
  onToggleWorkspacePin?: ToggleSidebarWorkspacePin;
  onWorkspacePress?: () => void;
}) {
  const { t } = useTranslation();
  const isCompact = useIsCompactFormFactor();
  const isTouchPlatform = isNative || isCompact;
  const trailing = useSidebarWorkspaceTrailing();
  const [isRenameOpen, setIsRenameOpen] = useState(false);
  const [isHiding, setIsHiding] = useState(false);
  const [isPressed, setIsPressed] = useState(false);
  const isArchiving = workspace.archivingAt !== null || isHiding;
  const isPinned = workspace.pinnedAt != null;

  const redirectAfterArchive = useCallback(() => {
    redirectIfArchivingActiveWorkspace({
      serverId: workspace.serverId,
      workspaceId: workspace.workspaceId,
      activeWorkspaceSelection: selected
        ? { serverId: workspace.serverId, workspaceId: workspace.workspaceId }
        : null,
    });
  }, [selected, workspace]);

  const archiveController = useWorkspaceArchive({
    serverId: workspace.serverId,
    workspaceId: workspace.workspaceId,
    workspaceKind: workspace.workspaceKind,
    name: workspace.name,
    ...toWorktreeArchiveRisk(workspace),
    onArchiveStarted: redirectAfterArchive,
    onSetHiding: setIsHiding,
  });

  const handleArchive = useCallback(() => {
    if (isArchiving) return;
    archiveController.archive();
  }, [archiveController, isArchiving]);

  const handleOpenRename = useCallback(() => setIsRenameOpen(true), []);
  const handleCloseRename = useCallback(() => setIsRenameOpen(false), []);
  const handleTogglePin = useCallback(() => {
    onToggleWorkspacePin?.(workspace);
  }, [onToggleWorkspacePin, workspace]);
  const onTogglePin = canPin ? handleTogglePin : undefined;
  const handlePressIn = useCallback(() => setIsPressed(true), []);
  const handlePressOut = useCallback(() => setIsPressed(false), []);

  return (
    <>
      <SidebarWorkspaceRowFrame workspace={workspace}>
        {({ isHovered, contextMenuOpen, onContextMenuOpenChange, hoverHandlers }) => {
          const {
            trailingPresentation,
            showKebab: showKebabInSlot,
            showScrim,
            renderSlot,
            reserveSlotWidth,
          } = resolveTrailingActionVisibility({
            workspace,
            trailing,
            hasMenu: true,
            isHovered,
            isTouchPlatform,
            showShortcut: false,
          });
          const backdrop = getSidebarRowBackdrop({
            isDragging: false,
            isPressed,
            selected,
            isHovered,
          });
          return (
            <View style={styles.nestedRowContainer} {...hoverHandlers}>
              <SidebarWorkspaceContextMenu
                contextMenuOpen={contextMenuOpen}
                onContextMenuOpenChange={onContextMenuOpenChange}
                workspace={workspace}
                workspaceKey={workspace.workspaceKey}
                serverId={workspace.serverId}
                workspaceId={workspace.workspaceId}
                onRename={handleOpenRename}
                onArchive={handleArchive}
                archiveLabel={t("sidebar.workspace.actions.archive")}
                archiveStatus={isArchiving ? "pending" : "idle"}
                archivePendingLabel={t("sidebar.workspace.actions.archiving")}
                isPinned={isPinned}
                onTogglePin={onTogglePin}
                disabled={isArchiving}
                accessibilityRole="button"
                testID={`sidebar-project-chat-${workspace.workspaceKey}`}
                onPressIn={handlePressIn}
                onPressOut={handlePressOut}
                onPress={() => {
                  onWorkspacePress?.();
                  openWorkspaceFromList({
                    serverId: workspace.serverId,
                    workspaceId: workspace.workspaceId,
                  });
                }}
                style={[
                  styles.nestedRow,
                  sidebarWorkspaceRowStyles.rowIndented,
                  isHovered && !selected && styles.rowHovered,
                  selected && styles.nestedRowSelected,
                  isPressed && styles.nestedRowPressed,
                ]}
                highlightStyle={styles.nestedRowHighlight}
              >
                <SidebarWorkspaceRowContent
                  workspace={workspace}
                  backdrop={backdrop}
                  isHovered={isHovered}
                  isLoading={isArchiving}
                >
                  {renderSlot ? (
                    <ProjectNestedChatActionSlot
                      workspace={workspace}
                      backdrop={backdrop}
                      trailing={trailing}
                      trailingPresentation={trailingPresentation}
                      showKebab={showKebabInSlot}
                      showScrim={showScrim}
                      reserveSlotWidth={reserveSlotWidth}
                      isPinned={isPinned}
                      onTogglePin={onTogglePin}
                      onRename={handleOpenRename}
                      onArchive={handleArchive}
                      archiveLabel={t("sidebar.workspace.actions.archive")}
                      archiveStatus={isArchiving ? "pending" : "idle"}
                      archivePendingLabel={t("sidebar.workspace.actions.archiving")}
                    />
                  ) : null}
                </SidebarWorkspaceRowContent>
              </SidebarWorkspaceContextMenu>
            </View>
          );
        }}
      </SidebarWorkspaceRowFrame>

      <WorkspaceRenameModal
        visible={isRenameOpen}
        workspace={workspace}
        onClose={handleCloseRename}
        testID={`sidebar-project-chat-rename-modal-${workspace.workspaceKey}`}
      />
    </>
  );
}

function ProjectNestedChatActionSlot({
  workspace,
  backdrop,
  trailing,
  trailingPresentation,
  showKebab,
  showScrim,
  reserveSlotWidth,
  isPinned,
  onTogglePin,
  onRename,
  onArchive,
  archiveLabel,
  archiveStatus,
  archivePendingLabel,
}: {
  workspace: SidebarWorkspaceEntry;
  backdrop: SidebarSurfaceBackdrop;
  trailing: SidebarWorkspaceTrailing;
  trailingPresentation: SidebarWorkspaceTrailingPresentation;
  showKebab: boolean;
  showScrim: boolean;
  reserveSlotWidth: boolean;
  isPinned: boolean;
  onTogglePin?: () => void;
  onRename: () => void;
  onArchive: () => void;
  archiveLabel: string;
  archiveStatus: "idle" | "pending";
  archivePendingLabel: string;
}) {
  const kebab = useOpenKebabMenuVisibility(showKebab);
  return (
    <SidebarWorkspaceTrailingActionSlot reserveWidth={reserveSlotWidth}>
      <SidebarWorkspaceTrailingActionBase presentation={trailingPresentation}>
        <SidebarWorkspaceTrailingContent workspace={workspace} trailing={trailing} />
      </SidebarWorkspaceTrailingActionBase>
      <SidebarWorkspaceTrailingActionOverlay
        visible={kebab.showKebab}
        scrimBackdrop={showScrim ? backdrop : undefined}
      >
        {kebab.showKebab ? (
          <SidebarWorkspaceMenu
            {...kebab.menuProps}
            workspaceKey={workspace.workspaceKey}
            serverId={workspace.serverId}
            workspaceId={workspace.workspaceId}
            workspaceLabels={workspace.labels}
            onRename={onRename}
            onArchive={onArchive}
            archiveLabel={archiveLabel}
            archiveStatus={archiveStatus}
            archivePendingLabel={archivePendingLabel}
            isPinned={isPinned}
            onTogglePin={onTogglePin}
          />
        ) : null}
      </SidebarWorkspaceTrailingActionOverlay>
    </SidebarWorkspaceTrailingActionSlot>
  );
}

const styles = StyleSheet.create((theme) => ({
  section: {
    paddingBottom: theme.spacing[2],
    gap: theme.spacing[0.5],
  },
  headerAction: {
    width: density.iconButton,
    height: density.iconButton,
    alignItems: "center",
    justifyContent: "center",
    borderRadius: theme.borderRadius.md,
  },
  iconBtnHovered: {
    backgroundColor: theme.colors.surfaceSidebarHover,
  },
  errorText: {
    color: theme.colors.statusDanger,
    fontSize: theme.fontSize.sm,
    paddingHorizontal: theme.spacing[2],
  },
  inlineEditor: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[1],
    paddingHorizontal: theme.spacing[1],
    paddingVertical: theme.spacing[0.5],
  },
  inlineInput: {
    flex: 1,
    minHeight: density.rowHeight,
    paddingHorizontal: theme.spacing[2],
    borderRadius: theme.borderRadius.lg,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface0,
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
  },
  inlineBtn: {
    width: density.iconButton,
    height: density.iconButton,
    alignItems: "center",
    justifyContent: "center",
    borderRadius: theme.borderRadius.md,
  },
  inlineBtnActive: {
    backgroundColor: theme.colors.surface2,
  },
  isolatedLock: {
    marginLeft: 2,
    opacity: 0.72,
    flexShrink: 0,
  },
  emptyRow: {
    minHeight: density.rowHeight,
    paddingHorizontal: theme.spacing[2],
    borderRadius: theme.borderRadius.lg,
    justifyContent: "center",
  },
  emptyText: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    lineHeight: SIDEBAR_ROW_LINE_HEIGHT,
  },
  projectGroup: {
    gap: theme.spacing[0.5],
  },
  folderRow: {
    flexDirection: "row",
    alignItems: "center",
    minHeight: density.rowHeight,
    borderRadius: theme.borderRadius.lg,
    paddingLeft: theme.spacing[1],
    paddingRight: 4,
    gap: theme.spacing[1],
  },
  rowHovered: {
    backgroundColor: theme.colors.surfaceSidebarHover,
  },
  folderRowSelected: {
    backgroundColor: theme.colors.surface2,
  },
  chevronBtn: {
    width: { xs: 36, md: 20 },
    height: density.iconButton,
    alignItems: "center",
    justifyContent: "center",
    borderRadius: theme.borderRadius.sm,
  },
  folderMain: {
    flex: 1,
    minWidth: 0,
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    minHeight: density.rowHeight,
  },
  folderIconSlot: {
    width: densityIconBox("md"),
    height: densityIconBox("md"),
    alignItems: "center",
    justifyContent: "center",
    flexShrink: 0,
  },
  folderName: {
    flex: 1,
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    lineHeight: SIDEBAR_ROW_LINE_HEIGHT,
    fontWeight: theme.fontWeight.normal,
    opacity: 0.84,
  },
  folderNameActive: {
    opacity: 1,
    fontWeight: theme.fontWeight.medium,
  },
  countBadge: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    paddingRight: theme.spacing[1.5],
  },
  folderActions: {
    flexDirection: "row",
    alignItems: "center",
    gap: 2,
  },
  trailingBtn: {
    width: density.iconButton,
    height: density.iconButton,
    alignItems: "center",
    justifyContent: "center",
    borderRadius: theme.borderRadius.md,
  },
  pressed: {
    opacity: 0.72,
  },
  menuItemRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
  },
  menuItemText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
  },
  menuItemDanger: {
    color: theme.colors.statusDanger,
    fontSize: theme.fontSize.base,
  },
  nestedList: {
    gap: theme.spacing[0.5],
    paddingBottom: theme.spacing[1],
  },
  nestedEmpty: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    lineHeight: SIDEBAR_ROW_LINE_HEIGHT,
    paddingVertical: theme.spacing[1],
    paddingLeft: theme.spacing[2] + theme.spacing[2],
    paddingRight: theme.spacing[3],
  },
  nestedRowContainer: {
    position: "relative",
  },
  nestedRow: {
    minHeight: density.rowHeight,
    paddingVertical: theme.spacing[2],
    paddingLeft: theme.spacing[2],
    paddingRight: theme.spacing[3],
    borderRadius: theme.borderRadius.lg,
    flexDirection: "column",
    alignItems: "stretch",
    justifyContent: "center",
    gap: theme.spacing[1],
    userSelect: "none",
  },
  nestedRowSelected: {
    backgroundColor: theme.colors.surfaceSidebarSelected,
  },
  nestedRowPressed: {
    backgroundColor: theme.colors.surface2,
  },
  nestedRowHighlight: {
    backgroundColor: theme.colors.interactionHighlight,
  },
}));
