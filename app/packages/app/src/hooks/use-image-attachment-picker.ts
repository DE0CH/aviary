import { useCallback, useRef } from "react";
import { Alert } from "react-native";
import * as ImagePicker from "expo-image-picker";
import { useTranslation } from "react-i18next";
import { getDesktopHost, isElectronRuntime } from "@/desktop/host";
import {
  normalizePickedImageAssets,
  normalizePickedLibraryAssets,
  pickImagesWithDesktopDialog,
  type PickedImageAttachmentInput,
  type PickedLibraryMediaResult,
} from "@/hooks/image-attachment-picker";
import { isWeb } from "@/constants/platform";
import { takeCameraPhoto } from "@/hooks/camera-photo";

interface UseImageAttachmentPickerResult {
  pickLibraryMedia: () => Promise<PickedLibraryMediaResult | null>;
  /** One photo from the system camera (native only). */
  takePhoto: () => Promise<PickedImageAttachmentInput[] | null>;
}

export function useImageAttachmentPicker(): UseImageAttachmentPickerResult {
  const { t } = useTranslation();
  const [mediaPermission, requestMediaPermission] = ImagePicker.useMediaLibraryPermissions();
  const isPickingRef = useRef(false);

  const ensurePermission = useCallback(async () => {
    let currentPermission = mediaPermission;

    if (
      !currentPermission ||
      currentPermission.status === ImagePicker.PermissionStatus.UNDETERMINED
    ) {
      currentPermission = await requestMediaPermission();
    } else if (!currentPermission.granted) {
      currentPermission = await requestMediaPermission();
    }

    if (!currentPermission?.granted) {
      Alert.alert(
        t("imageAttachmentPicker.permissionTitle"),
        t("imageAttachmentPicker.permissionMessage"),
      );
      return false;
    }

    return true;
  }, [mediaPermission, requestMediaPermission, t]);

  const pickLibraryMedia = useCallback(async (): Promise<PickedLibraryMediaResult | null> => {
    if (isPickingRef.current) {
      return null;
    }

    isPickingRef.current = true;

    try {
      if (isWeb && isElectronRuntime()) {
        const selectedImages = await pickImagesWithDesktopDialog(getDesktopHost()?.dialog);
        if (selectedImages.length === 0) {
          return null;
        }
        return { images: selectedImages, files: [] };
      }

      const hasPermission = await ensurePermission();
      if (!hasPermission) {
        return null;
      }

      const pendingResult = await ImagePicker.getPendingResultAsync();
      if (pendingResult && "canceled" in pendingResult && !pendingResult.canceled) {
        return await normalizePickedLibraryAssets(pendingResult.assets);
      }

      const result = await ImagePicker.launchImageLibraryAsync({
        mediaTypes: ["images", "videos"] as ImagePicker.MediaType[],
        allowsMultipleSelection: true,
        quality: 0.8,
      });

      if (result.canceled) {
        return null;
      }

      return await normalizePickedLibraryAssets(result.assets);
    } catch (error) {
      console.error("[ImageAttachmentPicker] Failed to pick media:", error);
      Alert.alert(t("imageAttachmentPicker.errorTitle"), t("imageAttachmentPicker.failedToSelect"));
      return null;
    } finally {
      isPickingRef.current = false;
    }
  }, [ensurePermission, t]);

  const takePhoto = useCallback(async () => {
    if (isPickingRef.current) {
      return null;
    }

    isPickingRef.current = true;

    try {
      const result = await takeCameraPhoto(ImagePicker);
      if (result.kind === "denied") {
        Alert.alert(
          t("imageAttachmentPicker.permissionTitle"),
          t("imageAttachmentPicker.cameraPermissionMessage"),
        );
        return null;
      }
      if (result.kind === "cancelled") {
        return null;
      }
      return await normalizePickedImageAssets(result.assets);
    } catch (error) {
      console.error("[ImageAttachmentPicker] Failed to take a photo:", error);
      Alert.alert(t("imageAttachmentPicker.errorTitle"), t("imageAttachmentPicker.failedToTakePhoto"));
      return null;
    } finally {
      isPickingRef.current = false;
    }
  }, [t]);

  return { pickLibraryMedia, takePhoto };
}
