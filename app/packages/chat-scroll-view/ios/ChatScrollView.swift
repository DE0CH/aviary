import ExpoModulesCore
import UIKit

private final class ChatInnerScrollView: UIScrollView {
  override func touchesShouldCancel(in view: UIView) -> Bool {
    return true
  }
}

public final class ChatScrollView: ExpoView, UIScrollViewDelegate {
  // Event dispatchers matched by property name via ExpoModulesCore Mirror.
  let onChatScroll = EventDispatcher()
  let onChatScrollBeginDrag = EventDispatcher()
  let onChatScrollEndDrag = EventDispatcher()
  let onChatMomentumScrollBegin = EventDispatcher()
  let onChatMomentumScrollEnd = EventDispatcher()
  let onPinnedToBottomChange = EventDispatcher()
  let onChatContentSizeChange = EventDispatcher()

  private let scrollView = ChatInnerScrollView()
  private let contentHostView = UIView()

  // Single native state machine (mirrors src/scroll-state.ts).
  private var sessionKey: String = ""
  private var pinnedToBottom: Bool = true
  private var lastEmittedPinned: Bool? = nil
  private var hasInitialPositioned: Bool = false

  private var followEpoch: Int = 0
  private var lastHandledFollowEpoch: Int = 0
  private var followAnimated: Bool = false
  private var detachEpoch: Int = 0
  private var lastHandledDetachEpoch: Int = 0

  private var topInset: CGFloat = 0
  private var bottomInset: CGFloat = 0
  private var nearBottomThreshold: CGFloat = 32

  private var isDragging: Bool = false
  private var isDecelerating: Bool = false
  private var isApplyingNativeOffset: Bool = false

  private var lastObservedOffsetY: CGFloat = 0
  private var dragStartOffsetY: CGFloat = 0
  private var contentHeightHint: CGFloat = 0
  private var lastReportedContentSize: CGSize = .zero

  private weak var observedContentChild: UIView?
  private var contentBoundsObservation: NSKeyValueObservation?
  private var contentCenterObservation: NSKeyValueObservation?

  private weak var anchorView: UIView?
  private var lastAnchorMinY: CGFloat = 0
  private var anchorCenterObservation: NSKeyValueObservation?
  private var anchorBoundsObservation: NSKeyValueObservation?

  // Optional CADisplayLink frame-by-frame jitter telemetry probe (disabled unless explicitly started).
  private var displayLink: CADisplayLink?
  private var probeTargetId: String = ""
  private var probeFound: Bool = false
  private var probeFrameCount: Int = 0
  private var probeInitialY: CGFloat? = nil
  private var probeLastY: CGFloat? = nil
  private var probeMinY: CGFloat? = nil
  private var probeMaxY: CGFloat? = nil
  private var probeMaxFrameDrift: CGFloat = 0
  private var probeMaxTotalDrift: CGFloat = 0
  private var probeLastOffsetY: CGFloat? = nil
  private var probeMaxOffsetDrift: CGFloat = 0

  private let epsilon: CGFloat = 0.25

  public required init(appContext: AppContext? = nil) {
    super.init(appContext: appContext)
    clipsToBounds = true

    scrollView.delegate = self
    scrollView.alwaysBounceVertical = true
    scrollView.alwaysBounceHorizontal = false
    scrollView.showsHorizontalScrollIndicator = false
    scrollView.showsVerticalScrollIndicator = true
    scrollView.contentInsetAdjustmentBehavior = .never
    scrollView.automaticallyAdjustsScrollIndicatorInsets = false
    scrollView.keyboardDismissMode = .none
    scrollView.delaysContentTouches = false
    scrollView.canCancelContentTouches = true

    contentHostView.clipsToBounds = false
    scrollView.addSubview(contentHostView)
    addSubview(scrollView)
  }

  public override func willMove(toWindow newWindow: UIWindow?) {
    super.willMove(toWindow: newWindow)
    if newWindow == nil {
      stopDisplayLink()
    }
  }

  deinit {
    stopDisplayLink()
    clearContentObservers()
    clearAnchorObservers()
  }

  // MARK: - Fabric child mounting

  public override func mountChildComponentView(_ childComponentView: UIView, index: Int) {
    let clampedIndex = max(0, min(index, contentHostView.subviews.count))
    contentHostView.insertSubview(childComponentView, at: clampedIndex)
    attachContentChildObserverIfNeeded()
    setNeedsLayout()
  }

  public override func unmountChildComponentView(_ childComponentView: UIView, index: Int) {
    if childComponentView === observedContentChild {
      clearContentObservers()
    }
    if childComponentView === anchorView {
      clearAnchorObservers()
    }
    childComponentView.removeFromSuperview()
    attachContentChildObserverIfNeeded()
    setNeedsLayout()
  }

  private func attachContentChildObserverIfNeeded() {
    let primaryChild = contentHostView.subviews.first
    if primaryChild === observedContentChild {
      return
    }
    clearContentObservers()
    guard let child = primaryChild else {
      return
    }
    observedContentChild = child
    // UIView.bounds/center are NOT KVO-compliant in UIKit; CALayer.bounds/position ARE KVO-compliant
    // and fire synchronously inside Fabric's updateLayoutMetrics: during the same CATransaction.
    contentBoundsObservation = child.layer.observe(\.bounds, options: [.new]) { [weak self] _, _ in
      self?.setNeedsLayout()
    }
    contentCenterObservation = child.layer.observe(\.position, options: [.new]) { [weak self] _, _ in
      self?.setNeedsLayout()
    }
  }

  private func clearContentObservers() {
    contentBoundsObservation?.invalidate()
    contentBoundsObservation = nil
    contentCenterObservation?.invalidate()
    contentCenterObservation = nil
    observedContentChild = nil
  }

  private func clearAnchorObservers() {
    anchorCenterObservation?.invalidate()
    anchorCenterObservation = nil
    anchorBoundsObservation?.invalidate()
    anchorBoundsObservation = nil
    anchorView = nil
    lastAnchorMinY = 0
  }

  private func observeAnchor(_ view: UIView?, minY: CGFloat) {
    if view === anchorView {
      lastAnchorMinY = minY
      return
    }
    clearAnchorObservers()
    guard let view else {
      return
    }
    anchorView = view
    lastAnchorMinY = minY
    anchorCenterObservation = view.layer.observe(\.position, options: [.new]) { [weak self] _, _ in
      self?.setNeedsLayout()
    }
    anchorBoundsObservation = view.layer.observe(\.bounds, options: [.new]) { [weak self] _, _ in
      self?.setNeedsLayout()
    }
  }

  // MARK: - Props

  func setSessionKey(_ value: String) {
    if value == sessionKey {
      return
    }
    sessionKey = value
    pinnedToBottom = true
    hasInitialPositioned = false
    isDragging = false
    isDecelerating = false
    lastEmittedPinned = nil
    contentHeightHint = 0
    lastReportedContentSize = .zero
    clearAnchorObservers()
    setNeedsLayout()
  }

  func setFollowEpoch(_ value: Int) {
    followEpoch = value
  }

  func setFollowAnimated(_ value: Bool) {
    followAnimated = value
  }

  func setDetachEpoch(_ value: Int) {
    detachEpoch = value
  }

  func setTopInset(_ value: CGFloat) {
    let clamped = max(0, value)
    if abs(clamped - topInset) < 0.01 {
      return
    }
    topInset = clamped
    applyInsets()
    setNeedsLayout()
  }

  func setBottomInset(_ value: CGFloat) {
    let clamped = max(0, value)
    if abs(clamped - bottomInset) < 0.01 {
      return
    }
    bottomInset = clamped
    applyInsets()
    setNeedsLayout()
  }

  func setNearBottomThreshold(_ value: CGFloat) {
    nearBottomThreshold = max(0, value)
  }

  func setScrollEnabled(_ value: Bool) {
    scrollView.isScrollEnabled = value
  }

  func setShowsVerticalScrollIndicator(_ value: Bool) {
    scrollView.showsVerticalScrollIndicator = value
  }

  func setContentHeightHint(_ value: CGFloat) {
    let clamped = max(0, value)
    if abs(clamped - contentHeightHint) < 0.25 {
      return
    }
    contentHeightHint = clamped
    setNeedsLayout()
  }

  func setJitterProbeTargetId(_ value: String?) {
    let nextId = value?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    if nextId.isEmpty {
      if !probeTargetId.isEmpty {
        _ = stopJitterProbe()
      }
      return
    }
    if nextId != probeTargetId || displayLink == nil {
      startJitterProbe(targetTestId: nextId)
    }
  }

  /// Runs inside Fabric's finalizeUpdates BEFORE CoreAnimation's layoutSubviews pass for the same frame.
  func didUpdateProps() {
    if detachEpoch != lastHandledDetachEpoch {
      lastHandledDetachEpoch = detachEpoch
      if pinnedToBottom {
        pinnedToBottom = false
        captureCurrentAnchor()
        emitPinnedIfChanged(false)
      }
    }
    if followEpoch != lastHandledFollowEpoch {
      lastHandledFollowEpoch = followEpoch
      scrollToBottom(animated: followAnimated)
    }
  }

  // MARK: - Imperative commands

  func scrollToBottom(animated: Bool) {
    _ = syncContentSizeAndHostFrame()
    pinnedToBottom = true
    clearAnchorObservers()
    emitPinnedIfChanged(true)

    let bounds = computeBounds()
    let targetY = bounds.maxOffsetY
    if animated && abs(scrollView.contentOffset.y - targetY) > epsilon {
      scrollView.setContentOffset(CGPoint(x: 0, y: targetY), animated: true)
      hasInitialPositioned = true
      lastObservedOffsetY = targetY
    } else {
      applyNativeOffsetY(targetY, preserveMomentum: false)
      hasInitialPositioned = true
    }
  }

  func stopFollowing() {
    if pinnedToBottom {
      pinnedToBottom = false
      captureCurrentAnchor()
      emitPinnedIfChanged(false)
    }
  }

  func scrollToOffset(y: CGFloat, animated: Bool) {
    _ = syncContentSizeAndHostFrame()
    let bounds = computeBounds()
    let clamped = min(bounds.maxOffsetY, max(bounds.minOffsetY, y))
    let nearBottom = isNearBottom(offsetY: clamped)
    pinnedToBottom = nearBottom
    emitPinnedIfChanged(nearBottom)
    if animated {
      scrollView.setContentOffset(CGPoint(x: 0, y: clamped), animated: true)
    } else {
      applyNativeOffsetY(clamped, preserveMomentum: false)
    }
    if !pinnedToBottom {
      captureCurrentAnchor()
    }
  }

  // MARK: - Synchronous CATransaction layout pass

  public override func layoutSubviews() {
    super.layoutSubviews()

    if scrollView.frame != bounds {
      scrollView.frame = bounds
    }
    applyInsets()
    let contentHeight = syncContentSizeAndHostFrame()
    reconcileLayout(contentHeight: contentHeight)
  }

  private func measureLiveContentSize() -> (width: CGFloat, height: CGFloat) {
    let contentChild = contentHostView.subviews.first
    let liveHeight = max(0, contentChild?.bounds.height ?? 0)
    let resolvedHeight = liveHeight > 0 ? liveHeight : contentHeightHint
    let resolvedWidth = max(bounds.width, contentChild?.bounds.width ?? 0)
    return (resolvedWidth, resolvedHeight)
  }

  @discardableResult
  private func syncContentSizeAndHostFrame() -> CGFloat {
    let (contentWidth, contentHeight) = measureLiveContentSize()

    let hostFrame = CGRect(
      x: 0,
      y: 0,
      width: bounds.width,
      height: max(bounds.height, contentHeight)
    )
    if contentHostView.frame != hostFrame {
      contentHostView.frame = hostFrame
    }

    let nextContentSize = CGSize(width: bounds.width, height: contentHeight)
    if abs(scrollView.contentSize.width - nextContentSize.width) > 0.01
      || abs(scrollView.contentSize.height - nextContentSize.height) > 0.01
    {
      let wasApplying = isApplyingNativeOffset
      isApplyingNativeOffset = true
      scrollView.contentSize = nextContentSize
      isApplyingNativeOffset = wasApplying
    }

    if abs(lastReportedContentSize.width - contentWidth) > 0.5
      || abs(lastReportedContentSize.height - contentHeight) > 0.5
    {
      lastReportedContentSize = CGSize(width: contentWidth, height: contentHeight)
      onChatContentSizeChange([
        "width": Double(contentWidth),
        "height": Double(contentHeight),
      ])
    }

    return contentHeight
  }

  private func reconcileLayout(contentHeight: CGFloat) {
    let viewportHeight = scrollView.bounds.height
    if viewportHeight <= 0 || contentHeight <= 0 {
      return
    }

    let scrollBounds = computeBounds(contentHeight: contentHeight, viewportHeight: viewportHeight)
    let currentOffsetY = scrollView.contentOffset.y
    let userInteracting = isDragging || isDecelerating || scrollView.isTracking

    if pinnedToBottom {
      if !userInteracting {
        let targetY = scrollBounds.maxOffsetY
        if !hasInitialPositioned || abs(currentOffsetY - targetY) > epsilon {
          applyNativeOffsetY(targetY, preserveMomentum: false)
        }
        hasInitialPositioned = true
        emitPinnedIfChanged(true)
      }
      return
    }

    // Detached: check whether our anchor row shifted due to a top prepend or above-viewport growth.
    var anchorDeltaY: CGFloat = 0
    if let anchor = anchorView, anchor.isDescendant(of: contentHostView) {
      let newMinY = anchor.convert(CGPoint.zero, to: contentHostView).y
      anchorDeltaY = newMinY - lastAnchorMinY
    }

    if abs(anchorDeltaY) > epsilon {
      let clamped = min(
        scrollBounds.maxOffsetY,
        max(scrollBounds.minOffsetY, currentOffsetY + anchorDeltaY)
      )
      if abs(clamped - currentOffsetY) > epsilon {
        applyNativeOffsetY(clamped, preserveMomentum: isDecelerating)
      }
      hasInitialPositioned = true
    } else if !userInteracting {
      // Clamp only if collapsing content shrunk the scroll range past the current offset.
      if currentOffsetY > scrollBounds.maxOffsetY + epsilon {
        applyNativeOffsetY(scrollBounds.maxOffsetY, preserveMomentum: false)
      } else if currentOffsetY < scrollBounds.minOffsetY - epsilon {
        applyNativeOffsetY(scrollBounds.minOffsetY, preserveMomentum: false)
      }
      hasInitialPositioned = true
    }

    captureCurrentAnchor()
  }

  private func applyNativeOffsetY(_ targetY: CGFloat, preserveMomentum: Bool) {
    isApplyingNativeOffset = true
    defer { isApplyingNativeOffset = false }

    if preserveMomentum {
      var b = scrollView.bounds
      b.origin.y = targetY
      scrollView.bounds = b
    } else {
      scrollView.contentOffset = CGPoint(x: scrollView.contentOffset.x, y: targetY)
    }
    lastObservedOffsetY = targetY
  }

  private func applyInsets() {
    let targetInsets = UIEdgeInsets(top: topInset, left: 0, bottom: bottomInset, right: 0)
    if scrollView.contentInset != targetInsets {
      isApplyingNativeOffset = true
      scrollView.contentInset = targetInsets
      scrollView.verticalScrollIndicatorInsets = targetInsets
      isApplyingNativeOffset = false
    }
  }

  private func computeBounds(
    contentHeight: CGFloat? = nil,
    viewportHeight: CGFloat? = nil
  ) -> (minOffsetY: CGFloat, maxOffsetY: CGFloat) {
    let ch = max(0, contentHeight ?? scrollView.contentSize.height)
    let vh = max(0, viewportHeight ?? scrollView.bounds.height)
    let minY = -topInset
    let maxY = max(minY, ch + bottomInset - vh)
    return (minY, maxY)
  }

  private func distanceFromBottom(offsetY: CGFloat) -> CGFloat {
    let bounds = computeBounds()
    return max(0, bounds.maxOffsetY - offsetY)
  }

  private func isNearBottom(offsetY: CGFloat) -> Bool {
    return distanceFromBottom(offsetY: offsetY) <= nearBottomThreshold
  }

  private func emitPinnedIfChanged(_ pinned: Bool) {
    if lastEmittedPinned == pinned {
      return
    }
    lastEmittedPinned = pinned
    onPinnedToBottomChange(["pinned": pinned])
  }

  // MARK: - Anchor tracking (top-prepend preservation)

  private func findRowListContainer() -> UIView? {
    guard let contentChild = contentHostView.subviews.first else {
      return nil
    }
    for subview in contentChild.subviews {
      if subview.accessibilityIdentifier == "chat-row-list" {
        return subview
      }
    }
    return contentChild
  }

  private func captureCurrentAnchor() {
    guard let rowList = findRowListContainer() else {
      clearAnchorObservers()
      return
    }
    let visibleTop = scrollView.contentOffset.y + topInset
    var candidate: UIView? = nil
    var candidateMinY: CGFloat = 0

    for subview in rowList.subviews {
      if subview.isHidden || subview.bounds.height <= 0 {
        continue
      }
      let frameInHost = subview.convert(subview.bounds, to: contentHostView)
      if frameInHost.maxY > visibleTop + 1 {
        candidate = subview
        candidateMinY = frameInHost.minY
        break
      }
    }
    observeAnchor(candidate, minY: candidateMinY)
  }

  // MARK: - UIScrollViewDelegate

  private func scrollPayload() -> [String: Any] {
    let offset = scrollView.contentOffset
    let size = scrollView.contentSize
    let layout = scrollView.bounds.size
    return [
      "contentOffset": ["x": Double(offset.x), "y": Double(offset.y)],
      "contentSize": ["width": Double(size.width), "height": Double(size.height)],
      "layoutMeasurement": ["width": Double(layout.width), "height": Double(layout.height)],
      "timestamp": Date().timeIntervalSince1970 * 1000.0,
    ]
  }

  public func scrollViewWillBeginDragging(_ scrollView: UIScrollView) {
    // Self-healing guard: guarantee UIScrollView.contentSize matches live Fabric layout before drag.
    _ = syncContentSizeAndHostFrame()
    isDragging = true
    isDecelerating = false
    dragStartOffsetY = scrollView.contentOffset.y
    lastObservedOffsetY = scrollView.contentOffset.y
    onChatScrollBeginDrag(scrollPayload())
  }

  public func scrollViewDidScroll(_ scrollView: UIScrollView) {
    if isApplyingNativeOffset {
      return
    }
    let liveHeight = measureLiveContentSize().height
    if abs(scrollView.contentSize.height - liveHeight) > 0.5 {
      _ = syncContentSizeAndHostFrame()
    }
    let currentY = scrollView.contentOffset.y
    let userInteracting = isDragging || isDecelerating || scrollView.isTracking

    if pinnedToBottom && userInteracting {
      let movedUp = currentY < lastObservedOffsetY - 0.1 || currentY < dragStartOffsetY - 2.0
      let dist = distanceFromBottom(offsetY: currentY)
      if (movedUp && dist > 2) || dist > nearBottomThreshold {
        pinnedToBottom = false
        captureCurrentAnchor()
        emitPinnedIfChanged(false)
      }
    } else if !pinnedToBottom {
      captureCurrentAnchor()
    }

    lastObservedOffsetY = currentY
    onChatScroll(scrollPayload())
  }

  public func scrollViewDidEndDragging(_ scrollView: UIScrollView, willDecelerate decelerate: Bool) {
    isDragging = false
    isDecelerating = decelerate
    onChatScrollEndDrag(scrollPayload())
    if !decelerate {
      settleUserScroll()
    }
  }

  public func scrollViewWillBeginDecelerating(_ scrollView: UIScrollView) {
    isDecelerating = true
    onChatMomentumScrollBegin(scrollPayload())
  }

  public func scrollViewDidEndDecelerating(_ scrollView: UIScrollView) {
    isDecelerating = false
    onChatMomentumScrollEnd(scrollPayload())
    settleUserScroll()
  }

  private func settleUserScroll() {
    let near = isNearBottom(offsetY: scrollView.contentOffset.y)
    if near && !pinnedToBottom {
      pinnedToBottom = true
      clearAnchorObservers()
      emitPinnedIfChanged(true)
    } else if !near {
      captureCurrentAnchor()
    }
  }

  // MARK: - CADisplayLink Frame-by-Frame Jitter Probe

  func startJitterProbe(targetTestId: String) {
    stopDisplayLink()
    probeTargetId = targetTestId
    probeFound = false
    probeFrameCount = 0
    probeInitialY = nil
    probeLastY = nil
    probeMinY = nil
    probeMaxY = nil
    probeMaxFrameDrift = 0
    probeMaxTotalDrift = 0
    probeLastOffsetY = scrollView.contentOffset.y
    probeMaxOffsetDrift = 0

    let link = CADisplayLink(target: self, selector: #selector(sampleJitterFrame))
    link.add(to: .main, forMode: .common)
    displayLink = link
  }

  func stopJitterProbe() -> [String: Any] {
    stopDisplayLink()
    let liveHeight = measureLiveContentSize().height
    let report: [String: Any] = [
      "targetId": probeTargetId,
      "found": probeFound,
      "frameCount": probeFrameCount,
      "initialY": probeInitialY.map { Double($0) } ?? NSNull(),
      "minY": probeMinY.map { Double($0) } ?? NSNull(),
      "maxY": probeMaxY.map { Double($0) } ?? NSNull(),
      "maxFrameToFrameDriftPt": Double(probeMaxFrameDrift),
      "maxTotalDriftPt": Double(probeMaxTotalDrift),
      "maxOffsetDriftPt": Double(probeMaxOffsetDrift),
      "contentHeight": Double(liveHeight),
      "scrollViewContentHeight": Double(scrollView.contentSize.height),
    ]
    probeTargetId = ""
    return report
  }

  private func stopDisplayLink() {
    displayLink?.invalidate()
    displayLink = nil
  }

  @objc
  private func sampleJitterFrame() {
    guard !probeTargetId.isEmpty, let window = self.window else {
      return
    }
    let currentOffset = scrollView.contentOffset.y
    if let prevOffset = probeLastOffsetY {
      probeMaxOffsetDrift = max(probeMaxOffsetDrift, abs(currentOffset - prevOffset))
    }
    probeLastOffsetY = currentOffset

    guard let targetView = findDescendant(in: contentHostView, accessibilityId: probeTargetId) else {
      return
    }
    let screenY = targetView.convert(targetView.bounds, to: window).minY
    probeFound = true
    probeFrameCount += 1
    if probeInitialY == nil {
      probeInitialY = screenY
    }
    if let lastY = probeLastY {
      probeMaxFrameDrift = max(probeMaxFrameDrift, abs(screenY - lastY))
    }
    if let initialY = probeInitialY {
      probeMaxTotalDrift = max(probeMaxTotalDrift, abs(screenY - initialY))
    }
    probeLastY = screenY
    probeMinY = probeMinY.map { min($0, screenY) } ?? screenY
    probeMaxY = probeMaxY.map { max($0, screenY) } ?? screenY
  }

  private func findDescendant(in root: UIView, accessibilityId: String) -> UIView? {
    if root.accessibilityIdentifier == accessibilityId {
      return root
    }
    for subview in root.subviews {
      if let found = findDescendant(in: subview, accessibilityId: accessibilityId) {
        return found
      }
    }
    return nil
  }
}
