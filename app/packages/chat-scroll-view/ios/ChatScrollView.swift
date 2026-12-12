import ExpoModulesCore
import QuartzCore
import UIKit

private final class ChatInnerScrollView: UIScrollView {
  var onLayoutPass: (() -> Void)?

  override func touchesShouldCancel(in view: UIView) -> Bool {
    return true
  }

  override func layoutSubviews() {
    super.layoutSubviews()
    onLayoutPass?()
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
  private var lastEmittedScrollTime: CFTimeInterval = 0
  private var lastEmittedNearTop: Bool = false

  // Native O(log N) viewport culling for direct rows of chat-row-list so CoreAnimation only
  // composites rows within [visibleTop - 1.5*vh, visibleBottom + 1.5*vh] while keeping all
  // Fabric/TextKit views mounted at their exact Yoga frames.
  private var culledVisibleRange: Range<Int>? = nil
  private var culledRowCount: Int = 0
  private var rowListIsMonotonic: Bool = true
  private let cullOverscanMultiplier: CGFloat = 1.5
  private let cullMinRowCount: Int = 8

  private weak var observedContentChild: UIView?
  private var contentBoundsObservation: NSKeyValueObservation?
  private var contentCenterObservation: NSKeyValueObservation?
  private weak var observedRowList: UIView?
  private var rowListBoundsObservation: NSKeyValueObservation?
  private var rowListPositionObservation: NSKeyValueObservation?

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
    scrollView.keyboardDismissMode = .interactive
    scrollView.delaysContentTouches = false
    scrollView.canCancelContentTouches = true
    scrollView.onLayoutPass = { [weak self] in
      self?.syncContentSizeFastIfDrifted()
    }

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
    if primaryChild !== observedContentChild {
      clearContentObservers()
      if let child = primaryChild {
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
    }
    attachRowListObserverIfNeeded()
  }

  private func attachRowListObserverIfNeeded() {
    let rowList = findRowListContainer()
    if rowList === observedRowList || rowList === observedContentChild {
      return
    }
    rowListBoundsObservation?.invalidate()
    rowListBoundsObservation = nil
    rowListPositionObservation?.invalidate()
    rowListPositionObservation = nil
    observedRowList = rowList
    guard let list = rowList else {
      return
    }
    rowListBoundsObservation = list.layer.observe(\.bounds, options: [.new]) { [weak self] _, _ in
      self?.setNeedsLayout()
    }
    rowListPositionObservation = list.layer.observe(\.position, options: [.new]) { [weak self] _, _ in
      self?.setNeedsLayout()
    }
  }

  private func clearContentObservers() {
    contentBoundsObservation?.invalidate()
    contentBoundsObservation = nil
    contentCenterObservation?.invalidate()
    contentCenterObservation = nil
    observedContentChild = nil
    rowListBoundsObservation?.invalidate()
    rowListBoundsObservation = nil
    rowListPositionObservation?.invalidate()
    rowListPositionObservation = nil
    observedRowList = nil
    culledVisibleRange = nil
    culledRowCount = 0
    rowListIsMonotonic = true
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
    lastEmittedScrollTime = 0
    lastEmittedNearTop = false
    culledVisibleRange = nil
    culledRowCount = 0
    rowListIsMonotonic = true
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
    attachContentChildObserverIfNeeded()
    applyInsets()
    let contentHeight = syncContentSizeAndHostFrame(includeTailVisualExtent: true)
    reconcileLayout(contentHeight: contentHeight)
    updateVisibleRowCulling(forceFullSync: true)
  }

  private struct MeasuredContentMetrics {
    let width: CGFloat
    let height: CGFloat
    let contentChildBoundsHeight: CGFloat
    let contentChildFrameMaxY: CGFloat
    let visualMaxY: CGFloat
  }

  private func measureVisualContentMaxY(
    in view: UIView,
    relativeTo host: UIView,
    depth: Int,
    ignoreSelfHidden: Bool = false
  ) -> CGFloat {
    if (!ignoreSelfHidden && view.isHidden) || view.alpha <= 0.001 {
      return 0
    }
    let frameInHost = view.convert(view.bounds, to: host)
    var maxY = frameInHost.maxY

    // Non-scrolling UITextView (e.g. react-native-enriched-markdown) with clipsToBounds == false
    // can paint lines past its Yoga frame if TextKit layout exceeds the measured bounds.
    if let textView = view as? UITextView, !textView.isScrollEnabled, !textView.clipsToBounds {
      let textContentH = textView.contentSize.height
      if textContentH.isFinite && textContentH > 0 {
        maxY = max(maxY, frameInHost.minY + textContentH)
      }
    }

    // Clipped views (e.g. EaseHeight spring containers) and nested scroll views bound their
    // own visible extent, so do not traverse inside them.
    if view.clipsToBounds || view is UIScrollView || depth >= 10 {
      return maxY
    }

    for subview in view.subviews {
      maxY = max(maxY, measureVisualContentMaxY(in: subview, relativeTo: host, depth: depth + 1))
    }
    return maxY
  }

  private func measureContentMetrics(includeTailVisualExtent: Bool) -> MeasuredContentMetrics {
    let contentChild = contentHostView.subviews.first
    let childBoundsH = max(0, contentChild?.bounds.height ?? 0)
    let childFrameMaxY = max(0, contentChild?.frame.maxY ?? 0)
    var visualMaxY = max(childBoundsH, childFrameMaxY)

    if includeTailVisualExtent, let contentChild {
      // O(1) tail inspection: only the final few rows of chat-row-list and trailing siblings
      // (liveAuxiliary / TurnFooter) can ever overflow the bottom of contentChild. Never walk
      // the full conversation tree.
      let rowList = findRowListContainer()
      for sibling in contentChild.subviews {
        if sibling === rowList {
          let rows = sibling.subviews
          let startIdx = max(0, rows.count - 3)
          for idx in startIdx..<rows.count {
            let row = rows[idx]
            if row.bounds.height <= 0 {
              continue
            }
            // Ignore row-culling isHidden on direct row wrappers so scrolling near the top
            // never shrinks contentSize when tail rows are culled off-screen.
            visualMaxY = max(
              visualMaxY,
              measureVisualContentMaxY(
                in: row,
                relativeTo: contentHostView,
                depth: 0,
                ignoreSelfHidden: true
              )
            )
          }
        } else {
          visualMaxY = max(
            visualMaxY,
            measureVisualContentMaxY(in: sibling, relativeTo: contentHostView, depth: 0)
          )
        }
      }
    }

    // Add trailing breathing room only when unclipped visual descendants genuinely overflow
    // contentChild's Yoga frame so the final line isn't flush against the composer bar.
    let overflowedVisualHeight = visualMaxY > childFrameMaxY + 1 ? visualMaxY + 16 : visualMaxY
    let liveHeight = max(childBoundsH, max(childFrameMaxY, overflowedVisualHeight))
    let resolvedHeight = liveHeight > 0 ? liveHeight : contentHeightHint
    let resolvedWidth = max(bounds.width, contentChild?.bounds.width ?? 0)

    return MeasuredContentMetrics(
      width: resolvedWidth,
      height: resolvedHeight,
      contentChildBoundsHeight: childBoundsH,
      contentChildFrameMaxY: childFrameMaxY,
      visualMaxY: visualMaxY
    )
  }

  /// Strict O(1) drift guard safe to call on every 120 Hz scroll / UIScrollView layout pass.
  private func syncContentSizeFastIfDrifted() {
    if isApplyingNativeOffset {
      return
    }
    guard let contentChild = contentHostView.subviews.first else {
      return
    }
    let fastHeight = max(contentChild.bounds.height, contentChild.frame.maxY)
    guard fastHeight > 0 else {
      return
    }
    if abs(scrollView.contentSize.height - fastHeight) > 0.5
      || abs(contentHostView.frame.height - max(bounds.height, fastHeight)) > 0.5
    {
      _ = syncContentSizeAndHostFrame(includeTailVisualExtent: true)
    }
  }

  @discardableResult
  private func syncContentSizeAndHostFrame(includeTailVisualExtent: Bool = true) -> CGFloat {
    let metrics = measureContentMetrics(includeTailVisualExtent: includeTailVisualExtent)
    let contentWidth = metrics.width
    let contentHeight = metrics.height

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
    updateVisibleRowCulling(forceFullSync: false)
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
    if let cached = observedRowList, cached.isDescendant(of: contentHostView) {
      return cached
    }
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

  /// O(log N) binary search for the first non-empty row ending after `visibleTopInRowList`.
  private func binarySearchAnchorIndex(
    in rows: [UIView],
    visibleTopInRowList: CGFloat
  ) -> Int? {
    var lo = 0
    var hi = rows.count
    while lo < hi {
      let mid = (lo + hi) >> 1
      if rows[mid].frame.maxY <= visibleTopInRowList + 1 {
        lo = mid + 1
      } else {
        hi = mid
      }
    }
    while lo < rows.count && rows[lo].frame.height <= 0 {
      lo += 1
    }
    return lo < rows.count ? lo : nil
  }

  /// O(log N) half-open range [start, end) of rows intersecting [windowTop, windowBottom] in rowList coords.
  private func binarySearchVisibleRange(
    in rows: [UIView],
    windowTop: CGFloat,
    windowBottom: CGFloat
  ) -> Range<Int> {
    let count = rows.count
    if count == 0 || windowBottom <= windowTop {
      return 0..<0
    }
    var lo = 0
    var hi = count
    while lo < hi {
      let mid = (lo + hi) >> 1
      if rows[mid].frame.maxY <= windowTop {
        lo = mid + 1
      } else {
        hi = mid
      }
    }
    let start = lo

    lo = start
    hi = count
    while lo < hi {
      let mid = (lo + hi) >> 1
      if rows[mid].frame.minY < windowBottom {
        lo = mid + 1
      } else {
        hi = mid
      }
    }
    return start..<lo
  }

  private func unhideAllRows(in rows: [UIView]) {
    for row in rows where row.isHidden {
      row.isHidden = false
    }
  }

  /// Native O(log N) + O(delta) viewport culling on direct rows of chat-row-list.
  /// Keeps rows inside [visibleTop - 1.5*vh, visibleBottom + 1.5*vh] visible and sets far off-screen
  /// rows `isHidden = true` so CoreAnimation/Metal composites O(1) layers regardless of chat length.
  private func updateVisibleRowCulling(forceFullSync: Bool) {
    guard let rowList = findRowListContainer(), rowList !== contentHostView.subviews.first else {
      return
    }
    let viewportH = scrollView.bounds.height
    guard viewportH > 0 else {
      return
    }
    let rows = rowList.subviews
    let count = rows.count

    if count < cullMinRowCount {
      if culledVisibleRange != nil {
        unhideAllRows(in: rows)
        culledVisibleRange = nil
      }
      culledRowCount = count
      rowListIsMonotonic = true
      return
    }

    let needsFullSync = forceFullSync || count != culledRowCount || culledVisibleRange == nil
    if needsFullSync {
      var monotonic = true
      var prevMinY: CGFloat = -.greatestFiniteMagnitude
      var prevMaxY: CGFloat = -.greatestFiniteMagnitude
      for row in rows {
        let f = row.frame
        if f.minY < prevMinY - 1 || f.maxY < prevMaxY - 1 {
          monotonic = false
          break
        }
        prevMinY = f.minY
        prevMaxY = f.maxY
      }
      rowListIsMonotonic = monotonic
      if !monotonic {
        unhideAllRows(in: rows)
        culledVisibleRange = nil
        culledRowCount = count
        return
      }
    } else if !rowListIsMonotonic {
      return
    }

    let rowListOriginY = rowList.convert(CGPoint.zero, to: contentHostView).y
    let overscan = viewportH * cullOverscanMultiplier
    let windowTop = (scrollView.contentOffset.y - overscan) - rowListOriginY
    let windowBottom = (scrollView.contentOffset.y + viewportH + overscan) - rowListOriginY
    let nextRange = binarySearchVisibleRange(
      in: rows,
      windowTop: windowTop,
      windowBottom: windowBottom
    )

    if needsFullSync {
      for idx in 0..<count {
        let row = rows[idx]
        let shouldHide = !nextRange.contains(idx)
        if row.isHidden != shouldHide {
          row.isHidden = shouldHide
        }
      }
      culledVisibleRange = nextRange
      culledRowCount = count
      return
    }

    guard let prevRange = culledVisibleRange else {
      return
    }
    if prevRange == nextRange {
      return
    }

    // Disjoint jump (e.g. jump-to-bottom or large fling): update only prevRange + nextRange.
    if prevRange.upperBound <= nextRange.lowerBound || nextRange.upperBound <= prevRange.lowerBound {
      for idx in prevRange where idx < count {
        let row = rows[idx]
        if !row.isHidden {
          row.isHidden = true
        }
      }
      for idx in nextRange where idx < count {
        let row = rows[idx]
        if row.isHidden {
          row.isHidden = false
        }
      }
    } else {
      if prevRange.lowerBound < nextRange.lowerBound {
        for idx in prevRange.lowerBound..<min(nextRange.lowerBound, count) {
          let row = rows[idx]
          if !row.isHidden {
            row.isHidden = true
          }
        }
      } else if nextRange.lowerBound < prevRange.lowerBound {
        for idx in nextRange.lowerBound..<min(prevRange.lowerBound, count) {
          let row = rows[idx]
          if row.isHidden {
            row.isHidden = false
          }
        }
      }

      if prevRange.upperBound > nextRange.upperBound {
        for idx in nextRange.upperBound..<min(prevRange.upperBound, count) {
          let row = rows[idx]
          if !row.isHidden {
            row.isHidden = true
          }
        }
      } else if nextRange.upperBound > prevRange.upperBound {
        for idx in prevRange.upperBound..<min(nextRange.upperBound, count) {
          let row = rows[idx]
          if row.isHidden {
            row.isHidden = false
          }
        }
      }
    }

    culledVisibleRange = nextRange
  }

  private func captureCurrentAnchor() {
    guard let rowList = findRowListContainer() else {
      clearAnchorObservers()
      return
    }
    let rows = rowList.subviews
    guard !rows.isEmpty else {
      clearAnchorObservers()
      return
    }
    let rowListOriginY = rowList.convert(CGPoint.zero, to: contentHostView).y
    let visibleTop = scrollView.contentOffset.y + topInset
    let visibleTopInRowList = visibleTop - rowListOriginY

    var candidate: UIView? = nil
    var candidateMinY: CGFloat = 0

    if rowListIsMonotonic, let idx = binarySearchAnchorIndex(in: rows, visibleTopInRowList: visibleTopInRowList) {
      let row = rows[idx]
      candidate = row
      candidateMinY = rowListOriginY + row.frame.minY
    } else {
      for subview in rows {
        if subview.bounds.height <= 0 {
          continue
        }
        let minY = rowListOriginY + subview.frame.minY
        let maxY = rowListOriginY + subview.frame.maxY
        if maxY > visibleTop + 1 {
          candidate = subview
          candidateMinY = minY
          break
        }
      }
    }
    if let candidate, candidate.isHidden {
      candidate.isHidden = false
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
    // O(1) tail guard: guarantee UIScrollView.contentSize matches live layout before drag starts.
    _ = syncContentSizeAndHostFrame(includeTailVisualExtent: true)
    isDragging = true
    isDecelerating = false
    dragStartOffsetY = scrollView.contentOffset.y
    lastObservedOffsetY = scrollView.contentOffset.y
    if !pinnedToBottom && anchorView == nil {
      captureCurrentAnchor()
    }
    lastEmittedScrollTime = CACurrentMediaTime()
    onChatScrollBeginDrag(scrollPayload())
  }

  public func scrollViewDidScroll(_ scrollView: UIScrollView) {
    if isApplyingNativeOffset {
      return
    }
    syncContentSizeFastIfDrifted()
    updateVisibleRowCulling(forceFullSync: false)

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
    }

    lastObservedOffsetY = currentY

    // Throttle steady-state JS bridge scroll notifications on 120 Hz ProMotion while always
    // forwarding immediately when crossing near-top (older history pagination) or during
    // drag/deceleration lifecycle events.
    let now = CACurrentMediaTime()
    let minOffsetY = -topInset
    let isNearTop = (currentY - minOffsetY) < 200
    let throttleInterval: CFTimeInterval = (topInset > 0 || isNearTop) ? 0.016 : 0.032
    if isNearTop != lastEmittedNearTop || (now - lastEmittedScrollTime) >= throttleInterval {
      lastEmittedNearTop = isNearTop
      lastEmittedScrollTime = now
      onChatScroll(scrollPayload())
    }
  }

  public func scrollViewDidEndDragging(_ scrollView: UIScrollView, willDecelerate decelerate: Bool) {
    isDragging = false
    isDecelerating = decelerate
    lastEmittedScrollTime = CACurrentMediaTime()
    onChatScrollEndDrag(scrollPayload())
    if !decelerate {
      settleUserScroll()
    }
  }

  public func scrollViewWillBeginDecelerating(_ scrollView: UIScrollView) {
    isDecelerating = true
    lastEmittedScrollTime = CACurrentMediaTime()
    onChatMomentumScrollBegin(scrollPayload())
  }

  public func scrollViewDidEndDecelerating(_ scrollView: UIScrollView) {
    isDecelerating = false
    lastEmittedScrollTime = CACurrentMediaTime()
    onChatMomentumScrollEnd(scrollPayload())
    settleUserScroll()
  }

  private func settleUserScroll() {
    _ = syncContentSizeAndHostFrame(includeTailVisualExtent: true)
    let near = isNearBottom(offsetY: scrollView.contentOffset.y)
    if near && !pinnedToBottom {
      pinnedToBottom = true
      clearAnchorObservers()
      emitPinnedIfChanged(true)
    } else if !near {
      captureCurrentAnchor()
    }
    updateVisibleRowCulling(forceFullSync: false)
    lastEmittedScrollTime = CACurrentMediaTime()
    onChatScroll(scrollPayload())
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
    let metrics = measureContentMetrics(includeTailVisualExtent: true)
    let scrollBounds = computeBounds(contentHeight: metrics.height)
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
      "contentHeight": Double(metrics.height),
      "contentChildBoundsHeight": Double(metrics.contentChildBoundsHeight),
      "contentChildFrameMaxY": Double(metrics.contentChildFrameMaxY),
      "visualContentMaxY": Double(metrics.visualMaxY),
      "contentHeightHint": Double(contentHeightHint),
      "scrollViewContentHeight": Double(scrollView.contentSize.height),
      "viewportHeight": Double(scrollView.bounds.height),
      "contentOffsetY": Double(scrollView.contentOffset.y),
      "maxOffsetY": Double(scrollBounds.maxOffsetY),
      "pinnedToBottom": pinnedToBottom,
      "topInset": Double(topInset),
      "bottomInset": Double(bottomInset),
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
