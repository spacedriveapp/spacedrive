import React, { useState, useEffect, useRef } from "react";
import {
  View,
  Text,
  Modal,
  Pressable,
  TextInput,
  ScrollView,
  ActivityIndicator,
  Alert,
} from "react-native";
import { useSafeAreaInsets } from "react-native-safe-area-context";
import { CameraView, useCameraPermissions } from "expo-camera";
import QRCode from "react-native-qrcode-svg";
import Clipboard from "@react-native-clipboard/clipboard";
import {
  findJoinSession,
  joinSessionsToCancel,
  openJoinIds,
  pairingFailure,
  unreportedCodeSessions,
  type JoinAttempt,
  type PairCancelInput,
  type PairCancelOutput,
  type PairGenerateInput,
  type PairGenerateOutput,
  type PairJoinInput,
  type PairJoinOutput,
  type PairStatusOutput,
  type PairingSessionSummary,
} from "@sd/ts-client";
import { useCoreAction, useCoreQuery } from "../client";

interface PairingPanelProps {
  isOpen: boolean;
  onClose: () => void;
  initialMode?: "generate" | "join";
}

export function PairingPanel({
  isOpen,
  onClose,
  initialMode = "generate",
}: PairingPanelProps) {
  const insets = useSafeAreaInsets();
  const [mode, setMode] = useState<"generate" | "join">(initialMode);
  const [joinCode, setJoinCode] = useState("");
  const [joinNodeId, setJoinNodeId] = useState("");
  const [generateFailure, setGenerateFailure] = useState<string | null>(null);
  // State for rendering, and a ref for code that runs after an await
  const [joinAttempt, setJoinAttempt] = useState<JoinAttempt | null>(null);
  const currentJoin = useRef<JoinAttempt | null>(null);
  const cancelQueue = useRef<Promise<PairingSessionSummary[]>>(
    Promise.resolve([]),
  );
  const sessionsBeforeCode = useRef<string[] | null>(null);
  const [showScanner, setShowScanner] = useState(false);
  const [permission, requestPermission] = useCameraPermissions();

  const generatePairing = useCoreAction<
    PairGenerateInput,
    PairGenerateOutput
  >("network.pair.generate");
  const joinPairing = useCoreAction<PairJoinInput, PairJoinOutput>(
    "network.pair.join",
  );
  const cancelPairing = useCoreAction<PairCancelInput, PairCancelOutput>(
    "network.pair.cancel",
  );

  const { data: pairingStatus, refetch: refetchStatus } =
    useCoreQuery<PairStatusOutput>("network.pair.status", null);

  // Poll status when in active pairing
  useEffect(() => {
    if (!isOpen) return;

    const interval = setInterval(() => {
      // Joins a running fetch, so a slow one is not restarted every second
      refetchStatus({ cancelRefetch: false });
    }, 1000);

    return () => clearInterval(interval);
  }, [isOpen, refetchStatus]);

  const sessions = pairingStatus?.sessions ?? [];
  const generatedId = generatePairing.data?.session_id;
  const generatedSession = sessions.find(({ id }) => id === generatedId);
  const joinSession = findJoinSession(sessions, joinAttempt, generatedId);

  // Kept here because the core drops old sessions, and the code stays unusable
  const sessionFailure = pairingFailure(generatedSession?.state);
  useEffect(() => {
    if (sessionFailure !== null) setGenerateFailure(sessionFailure);
  }, [sessionFailure]);

  const trackJoin = (attempt: JoinAttempt | null) => {
    currentJoin.current = attempt;
    setJoinAttempt(attempt);
  };

  // Cancels the sessions `pick` finds in a fresh list. Runs one at a time, and
  // a join waits for it: the same code gets the same session ID, so a late
  // cancel would end the new attempt. A failed cancel is passed over, since the
  // core lets a join replace a failed session.
  const cancelSessions = (
    pick: (sessions: PairingSessionSummary[]) => string[],
  ) => {
    const run = cancelQueue.current.then(async () => {
      const before = await refetchStatus();
      const ids = pick(before.data?.sessions ?? []);
      if (ids.length === 0) return before.data?.sessions ?? [];
      await Promise.allSettled(
        ids.map((id) => cancelPairing.mutateAsync({ session_id: id })),
      );
      const after = await refetchStatus();
      return after.data?.sessions ?? [];
    });
    cancelQueue.current = run.catch(() => []);
    return cancelQueue.current;
  };

  const handleGenerate = () => {
    if (generatedId) cancelSessions(() => [generatedId]);
    setGenerateFailure(null);
    sessionsBeforeCode.current = sessions.map(({ id }) => id);
    generatePairing.mutate({});
  };

  const startJoin = async (input: PairJoinInput) => {
    if (currentJoin.current || joinPairing.isSuccess) return;
    const preparing: JoinAttempt = {};
    trackJoin(preparing);
    joinPairing.reset();
    const remaining = await cancelSessions((current) =>
      joinSessionsToCancel(current, null, generatedId),
    );
    // Cleared or closed in the meantime
    if (currentJoin.current !== preparing) return;

    const attempt: JoinAttempt = { earlierIds: openJoinIds(remaining) };
    trackJoin(attempt);
    try {
      await joinPairing.mutateAsync(input);
    } catch {
      // Shown from joinPairing.error
    }
    if (currentJoin.current === attempt) trackJoin(null);
  };

  const handleJoin = () => {
    if (!joinCode.trim()) return;
    startJoin({
      code: joinCode,
      node_id: joinNodeId.trim() || null,
    });
  };

  const cancelGenerate = () => {
    const earlierIds = sessionsBeforeCode.current;
    sessionsBeforeCode.current = null;
    if (generatedId) {
      cancelSessions(() => [generatedId]);
    } else if (generatePairing.isPending && earlierIds) {
      // The session is open before its ID is reported. If another code was
      // requested since, the two cannot be told apart, so leave both.
      cancelSessions((current) =>
        sessionsBeforeCode.current
          ? []
          : unreportedCodeSessions(current, earlierIds),
      );
    }
    setGenerateFailure(null);
    generatePairing.reset();
  };

  const cancelJoin = () => {
    const attempt = currentJoin.current;
    const pairedDeviceId = joinPairing.data?.paired_device_id;
    trackJoin(null);
    cancelSessions((current) =>
      joinSessionsToCancel(current, attempt, generatedId, pairedDeviceId),
    );
    joinPairing.reset();
    setJoinCode("");
    setJoinNodeId("");
    setShowScanner(false);
  };

  const handleClose = () => {
    cancelGenerate();
    cancelJoin();
    onClose();
  };

  // The timer below outlives the render that starts it
  const latestClose = useRef(handleClose);
  useEffect(() => {
    latestClose.current = handleClose;
  });

  const copyCode = () => {
    if (generatePairing.data?.code) {
      Clipboard.setString(generatePairing.data.code);
      Alert.alert("Copied", "Pairing code copied to clipboard");
    }
  };

  const handleQRScan = (data: string) => {
    try {
      const parsed = JSON.parse(data);
      // QR code contains: { version, words, node_id, relay_url, session_id }
      if (parsed.words || parsed.code) {
        console.log(
          "[PairingPanel] QR scanned, auto-joining with full QR data",
        );
        const words = parsed.words || parsed.code;
        setJoinCode(words);
        setShowScanner(false);
        // Pass the ENTIRE QR JSON as the code for internet pairing
        startJoin({
          code: data, // Full QR JSON string
          node_id: parsed.node_id || null,
        });
      }
    } catch {
      // If not JSON, treat as plain word code (local pairing)
      console.log("[PairingPanel] QR scanned, auto-joining with plain code");
      setJoinCode(data);
      setShowScanner(false);
      // Just the words for local pairing
      startJoin({
        code: data,
        node_id: null,
      });
    }
  };

  const openScanner = async () => {
    if (!permission?.granted) {
      const result = await requestPermission();
      if (!result.granted) {
        Alert.alert(
          "Camera Permission",
          "Camera access is required to scan QR codes",
        );
        return;
      }
    }
    setShowScanner(true);
  };

  const isCompleted =
    generatedSession?.state === "Completed" || joinPairing.isSuccess;

  useEffect(() => {
    if (isCompleted) {
      const timer = setTimeout(() => {
        latestClose.current();
      }, 2000);
      return () => clearTimeout(timer);
    }
  }, [isCompleted]);

  if (!isOpen) return null;

  return (
    <Modal
      visible={isOpen}
      animationType="slide"
      transparent
      onRequestClose={handleClose}
    >
      <View className="flex-1 bg-black/50">
        <View
          className="flex-1 bg-app-box rounded-t-3xl overflow-hidden"
          style={{ marginTop: insets.top + 40 }}
        >
          {/* Header */}
          <View className="px-6 py-4 border-b border-app-line">
            <View className="flex-row items-center justify-between">
              <View>
                <Text className="text-lg font-semibold text-ink">
                  Device Pairing
                </Text>
                <Text className="text-xs text-ink-dull mt-0.5">
                  Connect another device to share files
                </Text>
              </View>
              <Pressable
                onPress={handleClose}
                className="p-2 active:bg-app-hover rounded-lg"
              >
                <Text className="text-ink-dull text-xl">✕</Text>
              </Pressable>
            </View>
          </View>

          {/* Mode Tabs */}
          <View className="flex-row border-b border-app-line">
            <Pressable
              onPress={() => setMode("generate")}
              className={`flex-1 px-6 py-3 ${
                mode === "generate" ? "border-b-2 border-accent" : ""
              }`}
            >
              <Text
                className={`text-sm font-medium text-center ${
                  mode === "generate" ? "text-accent" : "text-ink-dull"
                }`}
              >
                Generate Code
              </Text>
            </Pressable>
            <Pressable
              onPress={() => setMode("join")}
              className={`flex-1 px-6 py-3 ${
                mode === "join" ? "border-b-2 border-accent" : ""
              }`}
            >
              <Text
                className={`text-sm font-medium text-center ${
                  mode === "join" ? "text-accent" : "text-ink-dull"
                }`}
              >
                Join with Code
              </Text>
            </Pressable>
          </View>

          {/* Content */}
          <ScrollView
            className="flex-1"
            contentContainerStyle={{
              padding: 24,
              paddingBottom: insets.bottom + 24,
            }}
          >
            {mode === "generate" ? (
              <GenerateMode
                generatePairing={generatePairing}
                currentSession={generatedSession}
                failure={generateFailure}
                onGenerate={handleGenerate}
                isCompleted={isCompleted}
                onCancel={cancelGenerate}
                onCopyCode={copyCode}
              />
            ) : showScanner ? (
              <ScannerMode
                onScan={handleQRScan}
                onClose={() => setShowScanner(false)}
              />
            ) : (
              <JoinMode
                joinCode={joinCode}
                setJoinCode={setJoinCode}
                joinNodeId={joinNodeId}
                setJoinNodeId={setJoinNodeId}
                joinPairing={joinPairing}
                currentSession={joinSession}
                isLoading={joinAttempt !== null}
                isCompleted={isCompleted}
                onJoin={handleJoin}
                onCancel={cancelJoin}
                onOpenScanner={openScanner}
              />
            )}

            {/* Success State */}
            {isCompleted && (
              <View className="flex-row items-center gap-3 p-4 bg-accent/10 border border-accent/30 rounded-lg mt-6">
                <Text className="text-accent text-xl">✓</Text>
                <View className="flex-1">
                  <Text className="text-sm font-medium text-accent">
                    Pairing successful!
                  </Text>
                  <Text className="text-xs text-ink-dull mt-0.5">
                    {joinPairing.data
                      ? `Connected to ${joinPairing.data.device_name}`
                      : "Device paired"}
                  </Text>
                </View>
              </View>
            )}
          </ScrollView>
        </View>
      </View>
    </Modal>
  );
}

function GenerateMode({
  generatePairing,
  currentSession,
  failure,
  isCompleted,
  onGenerate,
  onCancel,
  onCopyCode,
}: any) {
  // A failed session cannot be used again, so its code is no longer shown
  const hasCode = generatePairing.data?.code && failure === null;
  const isLoading = generatePairing.isPending;
  const state = currentSession?.state;

  return (
    <View className="gap-6">
      {!hasCode ? (
        <>
          {/* Info */}
          <View className="flex-row gap-3 p-4 bg-sidebar-box/40 rounded-lg border border-sidebar-line">
            <View className="w-10 h-10 rounded-full bg-accent/10 items-center justify-center">
              <Text className="text-accent text-xl">◊</Text>
            </View>
            <View className="flex-1">
              <Text className="text-sm font-medium text-ink">How it works</Text>
              <Text className="text-xs text-ink-dull mt-1">
                Generate a secure code to share with another device. They'll
                scan or enter the code to connect.
              </Text>
            </View>
          </View>

          {/* Generate Button */}
          <Pressable
            onPress={onGenerate}
            disabled={isLoading}
            className={`flex-row items-center justify-center gap-2 px-4 py-3 rounded-lg ${
              isLoading ? "bg-accent/50" : "bg-accent active:bg-accent/90"
            }`}
          >
            {isLoading && <ActivityIndicator size="small" color="white" />}
            <Text className="text-white font-medium">
              {isLoading ? "Generating..." : "Generate Pairing Code"}
            </Text>
          </Pressable>
        </>
      ) : (
        <>
          {/* QR Code */}
          <View className="items-center gap-3">
            <Text className="text-sm text-ink-dull">
              Scan with mobile device
            </Text>
            <View className="p-4 bg-white rounded-lg">
              <QRCode value={generatePairing.data.qr_json} size={200} />
            </View>
          </View>

          {/* Word Code */}
          <View>
            <Text className="text-xs font-medium text-ink-dull uppercase tracking-wider mb-2">
              Or type manually:
            </Text>
            <View className="p-4 bg-sidebar-box border border-sidebar-line rounded-lg">
              <Text className="font-mono text-sm text-ink">
                {generatePairing.data.code}
              </Text>
            </View>
            <Pressable
              onPress={onCopyCode}
              className="mt-2 p-2 bg-app-box border border-app-line rounded-lg active:bg-app-hover"
            >
              <Text className="text-sm text-ink-dull text-center">
                Copy Code
              </Text>
            </Pressable>
          </View>

          {/* Status */}
          {state && (
            <View className="flex-row items-center gap-2 p-3 bg-app-box/40 rounded-lg border border-app-line">
              <View className="w-2 h-2 rounded-full bg-accent" />
              <Text className="text-sm text-ink-dull">
                {state === "Broadcasting" || state === "WaitingForConnection"
                  ? "Waiting for device to connect..."
                  : state === "Authenticating"
                    ? "Authenticating device..."
                    : state === "ExchangingKeys"
                      ? "Exchanging encryption keys..."
                      : "Ready to pair"}
              </Text>
            </View>
          )}

          {/* Cancel Button */}
          <Pressable
            onPress={onCancel}
            className="px-4 py-2.5 bg-app-box border border-app-line rounded-lg active:bg-app-hover"
          >
            <Text className="text-sm font-medium text-ink-dull text-center">
              Cancel
            </Text>
          </Pressable>
        </>
      )}

      {/* Pairing failure */}
      {failure !== null && !isCompleted && (
        <View className="flex-row gap-2 p-3 bg-red-500/10 border border-red-500/30 rounded-lg">
          <Text className="text-red-500 text-xl">⚠</Text>
          <View className="flex-1">
            <Text className="text-sm font-medium text-red-500">
              Pairing failed
            </Text>
            <Text className="text-xs text-ink-dull mt-0.5">{failure}</Text>
          </View>
        </View>
      )}

      {/* Error */}
      {generatePairing.isError && !isCompleted && (
        <View className="flex-row gap-2 p-3 bg-red-500/10 border border-red-500/30 rounded-lg">
          <Text className="text-red-500 text-xl">⚠</Text>
          <View className="flex-1">
            <Text className="text-sm font-medium text-red-500">
              Failed to generate code
            </Text>
            <Text className="text-xs text-ink-dull mt-0.5">
              {String(generatePairing.error)}
            </Text>
          </View>
        </View>
      )}
    </View>
  );
}

function JoinMode({
  joinCode,
  setJoinCode,
  joinNodeId,
  setJoinNodeId,
  joinPairing,
  currentSession,
  isLoading,
  isCompleted,
  onJoin,
  onCancel,
  onOpenScanner,
}: any) {
  const state = currentSession?.state;
  // Also after a success, until the screen closes itself
  const isLocked = isLoading || isCompleted || !!state;

  return (
    <View className="gap-6">
      {/* Instructions */}
      <View className="flex-row gap-3 p-4 bg-sidebar-box/40 rounded-lg border border-sidebar-line">
        <View className="w-10 h-10 rounded-full bg-accent/10 items-center justify-center">
          <Text className="text-accent text-xl">◊</Text>
        </View>
        <View className="flex-1">
          <Text className="text-sm font-medium text-ink">
            Enter pairing code
          </Text>
          <Text className="text-xs text-ink-dull mt-1">
            Scan the QR code or enter the 12-word code from the other device.
          </Text>
        </View>
      </View>

      {/* QR Scanner Button */}
      <Pressable
        onPress={onOpenScanner}
        disabled={isLocked}
        className={`flex-row items-center justify-center gap-2 px-4 py-3 rounded-lg border-2 border-dashed ${
          isLocked
            ? "border-app-line bg-app-box/50"
            : "border-accent bg-accent/10 active:bg-accent/20"
        }`}
      >
        <Text
          className={`text-xl ${
            isLocked ? "text-ink-faint" : "text-accent"
          }`}
        >
          📷
        </Text>
        <Text
          className={`font-medium ${
            isLocked ? "text-ink-faint" : "text-accent"
          }`}
        >
          Scan QR Code
        </Text>
      </Pressable>

      {/* Code Input */}
      <View>
        <Text className="text-xs font-medium text-ink-dull uppercase tracking-wider mb-2">
          Or Enter Code Manually
        </Text>
        <TextInput
          value={joinCode}
          onChangeText={setJoinCode}
          placeholder="brave-lion-sunset-river-eagle-mountain..."
          placeholderTextColor="hsl(235, 10%, 55%)"
          editable={!isLocked}
          multiline
          numberOfLines={3}
          className="px-4 py-3 bg-sidebar-box border border-sidebar-line rounded-lg text-sm text-ink"
          style={{ textAlignVertical: "top" }}
        />
        <Text className="text-xs text-ink-dull mt-2">
          Paste the full code or type the 12 words separated by hyphens
        </Text>
      </View>

      {/* Node ID Input */}
      <View>
        <Text className="text-xs font-medium text-ink-dull uppercase tracking-wider mb-2">
          Node ID <Text className="text-ink-faint">(optional)</Text>
        </Text>
        <TextInput
          value={joinNodeId}
          onChangeText={setJoinNodeId}
          placeholder="For cross-network pairing"
          placeholderTextColor="hsl(235, 10%, 55%)"
          editable={!isLocked}
          className="px-4 py-2.5 bg-sidebar-box border border-sidebar-line rounded-lg text-xs text-ink font-mono"
        />
      </View>

      {/* Status */}
      {state && (
        <View className="flex-row items-center gap-2 p-3 bg-app-box/40 rounded-lg border border-app-line">
          <View className="w-2 h-2 rounded-full bg-accent" />
          <Text className="text-sm text-ink-dull">
            {state === "Scanning" || state === "Connecting"
              ? "Finding device..."
              : state === "Authenticating"
                ? "Authenticating..."
                : state === "ExchangingKeys"
                  ? "Exchanging keys..."
                  : state === "EstablishingSession"
                    ? "Establishing secure session..."
                    : "Processing..."}
          </Text>
        </View>
      )}

      {/* Action Buttons */}
      <View className="flex-row gap-3">
        {state ? (
          <Pressable
            onPress={onCancel}
            className="flex-1 px-4 py-2.5 bg-app-box border border-app-line rounded-lg active:bg-app-hover"
          >
            <Text className="text-sm font-medium text-ink-dull text-center">
              Cancel
            </Text>
          </Pressable>
        ) : (
          <>
            <Pressable
              onPress={onCancel}
              className="px-6 py-2.5 bg-app-box border border-app-line rounded-lg active:bg-app-hover"
            >
              <Text className="text-sm font-medium text-ink-dull text-center">
                Clear
              </Text>
            </Pressable>
            <Pressable
              onPress={onJoin}
              disabled={isLocked || !joinCode.trim()}
              className={`flex-1 flex-row items-center justify-center gap-2 px-4 py-2.5 rounded-lg ${
                isLocked || !joinCode.trim()
                  ? "bg-accent/50"
                  : "bg-accent active:bg-accent/90"
              }`}
            >
              {isLoading && <ActivityIndicator size="small" color="white" />}
              <Text className="text-white font-medium">
                {isLoading ? "Joining..." : "Join"}
              </Text>
            </Pressable>
          </>
        )}
      </View>

      {/* Error */}
      {joinPairing.isError && !isCompleted && (
        <View className="flex-row gap-2 p-3 bg-red-500/10 border border-red-500/30 rounded-lg">
          <Text className="text-red-500 text-xl">⚠</Text>
          <View className="flex-1">
            <Text className="text-sm font-medium text-red-500">
              Failed to join
            </Text>
            <Text className="text-xs text-ink-dull mt-0.5">
              {String(joinPairing.error)}
            </Text>
          </View>
        </View>
      )}
    </View>
  );
}

function ScannerMode({
  onScan,
  onClose,
}: {
  onScan: (data: string) => void;
  onClose: () => void;
}) {
  const [scanned, setScanned] = React.useState(false);

  const handleBarCodeScanned = ({ data }: { data: string }) => {
    if (scanned) return;
    console.log("[Scanner] QR code scanned");
    setScanned(true);
    onScan(data);
  };

  return (
    <View className="flex-1 -mx-6 -my-6">
      <CameraView
        style={{ flex: 1 }}
        facing="back"
        barcodeScannerSettings={{
          barcodeTypes: ["qr"],
        }}
        onBarcodeScanned={scanned ? undefined : handleBarCodeScanned}
      >
        <View className="flex-1 items-center justify-center">
          <View className="w-64 h-64 border-2 border-accent rounded-lg" />
          <Text className="text-white text-center mt-4 px-6">
            {scanned ? "Scanned! Processing..." : "Point camera at QR code"}
          </Text>
        </View>
      </CameraView>

      <Pressable
        onPress={onClose}
        className="absolute top-4 right-4 p-3 bg-black/50 rounded-full"
      >
        <Text className="text-white text-xl">✕</Text>
      </Pressable>
    </View>
  );
}
