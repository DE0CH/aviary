package expo.modules.chatscrollview

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Rect
import android.view.Choreographer
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.widget.FrameLayout
import android.widget.ScrollView
import expo.modules.kotlin.AppContext
import expo.modules.kotlin.viewevent.EventDispatcher
import expo.modules.kotlin.views.ExpoView
import java.lang.ref.WeakReference
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

@SuppressLint("ViewConstructor")
class ChatScrollView(
  context: Context,
  appContext: AppContext
) : ExpoView(context, appContext) {

  private val onChatScroll by EventDispatcher()
  private val onChatScrollBeginDrag by EventDispatcher()
  private val onChatScrollEndDrag by EventDispatcher()
  private val onChatMomentumScrollBegin by EventDispatcher()
  private val onChatMomentumScrollEnd by EventDispatcher()
  private val onPinnedToBottomChange by EventDispatcher()
  private val onChatContentSizeChange by EventDispatcher()

  private val density: Float = resources.displayMetrics.density.coerceAtLeast(1f)
  private val scrollView: ChatInnerScrollView = ChatInnerScrollView(context)
  private val contentHost: ChatContentHost = ChatContentHost(context)

  // Single native state machine (mirrors src/scroll-state.ts).
  private var sessionKey: String = ""
  private var pinnedToBottom: Boolean = true
  private var lastEmittedPinned: Boolean? = null
  private var hasInitialPositioned: Boolean = false

  private var followEpoch: Int = 0
  private var lastHandledFollowEpoch: Int = 0
  private var followAnimated: Boolean = false
  private var detachEpoch: Int = 0
  private var lastHandledDetachEpoch: Int = 0

  private var topInsetPx: Int = 0
  private var lastAppliedTopInsetPx: Int = 0
  private var bottomInsetPx: Int = 0
  private var nearBottomThresholdPx: Float = 32f * density
  private var scrollEnabled: Boolean = true

  private var isDragging: Boolean = false
  private var isFlinging: Boolean = false
  private var isApplyingNativeScroll: Boolean = false

  private var lastObservedScrollY: Int = 0
  private var lastFlingCheckScrollY: Int = -1
  private var lastReportedContentW: Int = -1
  private var lastReportedContentH: Int = -1
  private var lastEmittedScrollTimeMs: Long = 0L
  private var lastEmittedNearTop: Boolean = false

  private var observedContentChild: View? = null
  private var anchorViewRef: WeakReference<View>? = null
  private var lastAnchorTopInHost: Int = 0

  // Optional Choreographer jitter probe (disabled unless explicitly started).
  private var probeActive: Boolean = false
  private var probeTargetId: String = ""
  private var probeFound: Boolean = false
  private var probeFrameCount: Int = 0
  private var probeInitialY: Float? = null
  private var probeLastY: Float? = null
  private var probeMinY: Float? = null
  private var probeMaxY: Float? = null
  private var probeMaxFrameDrift: Float = 0f
  private var probeMaxTotalDrift: Float = 0f
  private var probeLastScrollY: Int? = null
  private var probeMaxOffsetDrift: Float = 0f

  private val contentLayoutListener = View.OnLayoutChangeListener { _, _, _, _, _, _, _, _, _ ->
    syncContentAndReconcile()
  }

  private val flingCheckRunnable = object : Runnable {
    override fun run() {
      if (!isFlinging) return
      val currentY = scrollView.scrollY
      if (currentY == lastFlingCheckScrollY) {
        isFlinging = false
        onChatMomentumScrollEnd(scrollPayload())
        settleUserScroll()
      } else {
        lastFlingCheckScrollY = currentY
        scrollView.postOnAnimation(this)
      }
    }
  }

  private val jitterFrameCallback = object : Choreographer.FrameCallback {
    override fun doFrame(frameTimeNanos: Long) {
      if (!probeActive) return
      sampleJitterFrame()
      Choreographer.getInstance().postFrameCallback(this)
    }
  }

  init {
    clipChildren = true
    clipToPadding = true

    contentHost.clipChildren = false
    contentHost.clipToPadding = false
    scrollView.isFillViewport = false
    scrollView.isVerticalScrollBarEnabled = true
    scrollView.isHorizontalScrollBarEnabled = false
    scrollView.isNestedScrollingEnabled = true
    scrollView.overScrollMode = View.OVER_SCROLL_ALWAYS
    scrollView.addView(
      contentHost,
      FrameLayout.LayoutParams(
        ViewGroup.LayoutParams.MATCH_PARENT,
        ViewGroup.LayoutParams.WRAP_CONTENT
      )
    )
    super.addView(
      scrollView,
      LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)
    )
  }

  // MARK: - GroupView child forwarding

  fun addContentChild(child: View, index: Int) {
    val clamped = index.coerceIn(0, contentHost.childCount)
    contentHost.addView(child, clamped)
    attachContentChildListenerIfNeeded()
    syncContentAndReconcile()
  }

  fun getContentChildCount(): Int = contentHost.childCount

  fun getContentChildAt(index: Int): View? {
    return if (index in 0 until contentHost.childCount) contentHost.getChildAt(index) else null
  }

  fun removeContentChildAt(index: Int) {
    if (index in 0 until contentHost.childCount) {
      val child = contentHost.getChildAt(index)
      if (child === observedContentChild) {
        detachContentChildListener()
      }
      contentHost.removeViewAt(index)
      attachContentChildListenerIfNeeded()
      syncContentAndReconcile()
    }
  }

  fun removeContentChild(child: View) {
    if (child === observedContentChild) {
      detachContentChildListener()
    }
    contentHost.removeView(child)
    attachContentChildListenerIfNeeded()
    syncContentAndReconcile()
  }

  private fun attachContentChildListenerIfNeeded() {
    val primary = if (contentHost.childCount > 0) contentHost.getChildAt(0) else null
    if (primary === observedContentChild) return
    detachContentChildListener()
    if (primary != null) {
      observedContentChild = primary
      primary.addOnLayoutChangeListener(contentLayoutListener)
    }
  }

  private fun detachContentChildListener() {
    observedContentChild?.removeOnLayoutChangeListener(contentLayoutListener)
    observedContentChild = null
  }

  fun cleanup() {
    stopChoreographerProbe()
    scrollView.removeCallbacks(flingCheckRunnable)
    detachContentChildListener()
    anchorViewRef = null
  }

  // MARK: - Props

  fun setSessionKey(value: String) {
    if (value == sessionKey) return
    sessionKey = value
    pinnedToBottom = true
    hasInitialPositioned = false
    isDragging = false
    isFlinging = false
    scrollView.removeCallbacks(flingCheckRunnable)
    lastEmittedPinned = null
    lastReportedContentW = -1
    lastReportedContentH = -1
    lastEmittedScrollTimeMs = 0L
    lastEmittedNearTop = false
    anchorViewRef = null
    lastAnchorTopInHost = 0
    syncContentAndReconcile()
  }

  fun setFollowEpoch(value: Int) {
    followEpoch = value
  }

  fun setFollowAnimated(value: Boolean) {
    followAnimated = value
  }

  fun setDetachEpoch(value: Int) {
    detachEpoch = value
  }

  fun setTopInset(value: Double) {
    val nextPx = max(0, (value * density).roundToInt())
    if (nextPx == topInsetPx) return
    topInsetPx = nextPx
    syncContentAndReconcile()
  }

  fun setBottomInset(value: Double) {
    val nextPx = max(0, (value * density).roundToInt())
    if (nextPx == bottomInsetPx) return
    bottomInsetPx = nextPx
    syncContentAndReconcile()
  }

  fun setNearBottomThreshold(value: Double) {
    nearBottomThresholdPx = max(0.0, value).toFloat() * density
  }

  fun setScrollEnabled(value: Boolean) {
    scrollEnabled = value
  }

  fun setShowsVerticalScrollIndicator(value: Boolean) {
    scrollView.isVerticalScrollBarEnabled = value
  }

  fun setContentHeightHint(value: Double) {
    if (value > 0) {
      syncContentAndReconcile()
    }
  }

  fun setJitterProbeTargetId(value: String?) {
    val trimmed = value?.trim().orEmpty()
    if (trimmed.isEmpty()) {
      if (probeActive) stopJitterProbe()
      return
    }
    if (!probeActive || trimmed != probeTargetId) {
      startJitterProbe(trimmed)
    }
  }

  fun onDidUpdateProps() {
    if (detachEpoch != lastHandledDetachEpoch) {
      lastHandledDetachEpoch = detachEpoch
      if (pinnedToBottom) {
        pinnedToBottom = false
        captureCurrentAnchor()
        emitPinnedIfChanged(false)
      }
    }
    if (followEpoch != lastHandledFollowEpoch) {
      lastHandledFollowEpoch = followEpoch
      scrollToBottom(followAnimated)
    }
  }

  // MARK: - Imperative commands

  fun scrollToBottom(animated: Boolean) {
    pinnedToBottom = true
    anchorViewRef = null
    emitPinnedIfChanged(true)
    val maxY = computeMaxScrollY()
    if (animated && abs(scrollView.scrollY - maxY) > 1) {
      scrollView.smoothScrollTo(0, maxY)
      hasInitialPositioned = true
      lastObservedScrollY = maxY
    } else {
      applyNativeScrollY(maxY)
      hasInitialPositioned = true
    }
  }

  fun stopFollowing() {
    if (pinnedToBottom) {
      pinnedToBottom = false
      captureCurrentAnchor()
      emitPinnedIfChanged(false)
    }
  }

  fun scrollToOffset(yDp: Double, animated: Boolean) {
    val maxY = computeMaxScrollY()
    val targetPx = (yDp * density).roundToInt().coerceIn(0, maxY)
    val near = isNearBottom(targetPx)
    pinnedToBottom = near
    emitPinnedIfChanged(near)
    if (animated) {
      scrollView.smoothScrollTo(0, targetPx)
    } else {
      applyNativeScrollY(targetPx)
    }
    if (!pinnedToBottom) {
      captureCurrentAnchor()
    }
  }

  // MARK: - Layout & synchronous reconciliation

  override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
    val w = MeasureSpec.getSize(widthMeasureSpec)
    val h = MeasureSpec.getSize(heightMeasureSpec)
    setMeasuredDimension(w, h)
    scrollView.measure(
      MeasureSpec.makeMeasureSpec(w, MeasureSpec.EXACTLY),
      MeasureSpec.makeMeasureSpec(h, MeasureSpec.EXACTLY)
    )
  }

  override fun onLayout(changed: Boolean, l: Int, t: Int, r: Int, b: Int) {
    val w = max(0, r - l)
    val h = max(0, b - t)
    scrollView.measure(
      MeasureSpec.makeMeasureSpec(w, MeasureSpec.EXACTLY),
      MeasureSpec.makeMeasureSpec(h, MeasureSpec.EXACTLY)
    )
    scrollView.layout(0, 0, w, h)
    syncContentAndReconcile()
  }

  private fun syncContentAndReconcile() {
    val viewportW = scrollView.width
    val viewportH = scrollView.height
    if (viewportW <= 0 || viewportH <= 0) return

    val contentChild = if (contentHost.childCount > 0) contentHost.getChildAt(0) else null
    val contentW = max(viewportW, contentChild?.width ?: 0)
    val contentH = max(0, contentChild?.height ?: 0)

    if (contentChild != null && contentChild.top != topInsetPx) {
      contentChild.offsetTopAndBottom(topInsetPx - contentChild.top)
    }

    val hostH = max(viewportH, topInsetPx + contentH + bottomInsetPx)
    if (contentHost.width != viewportW || contentHost.height != hostH) {
      contentHost.measure(
        MeasureSpec.makeMeasureSpec(viewportW, MeasureSpec.EXACTLY),
        MeasureSpec.makeMeasureSpec(hostH, MeasureSpec.EXACTLY)
      )
      contentHost.layout(0, 0, viewportW, hostH)
    }

    if (abs(lastReportedContentW - contentW) > 1 || abs(lastReportedContentH - contentH) > 1) {
      lastReportedContentW = contentW
      lastReportedContentH = contentH
      onChatContentSizeChange(
        mapOf(
          "width" to (contentW / density).toDouble(),
          "height" to (contentH / density).toDouble()
        )
      )
    }

    val topInsetDelta = topInsetPx - lastAppliedTopInsetPx
    lastAppliedTopInsetPx = topInsetPx

    reconcileLayout(contentH = contentH, viewportH = viewportH, topInsetDelta = topInsetDelta)
  }

  private fun reconcileLayout(contentH: Int, viewportH: Int, topInsetDelta: Int) {
    if (viewportH <= 0 || contentH <= 0) return

    val maxY = max(0, topInsetPx + contentH + bottomInsetPx - viewportH)
    val currentY = scrollView.scrollY
    val userInteracting = isDragging || isFlinging

    if (pinnedToBottom) {
      if (!userInteracting) {
        if (!hasInitialPositioned || abs(currentY - maxY) > 1) {
          applyNativeScrollY(maxY)
        }
        hasInitialPositioned = true
        emitPinnedIfChanged(true)
      }
      return
    }

    val anchor = anchorViewRef?.get()
    val totalDelta = if (anchor != null && isDescendantOfHost(anchor)) {
      topInContentHost(anchor) - lastAnchorTopInHost
    } else {
      topInsetDelta
    }
    if (abs(totalDelta) > 1) {
      val clamped = (currentY + totalDelta).coerceIn(0, maxY)
      if (abs(clamped - currentY) > 1) {
        applyNativeScrollY(clamped)
      }
      hasInitialPositioned = true
    } else if (!userInteracting && currentY > maxY + 1) {
      applyNativeScrollY(maxY)
      hasInitialPositioned = true
    } else {
      hasInitialPositioned = true
    }

    captureCurrentAnchor()
  }

  private fun applyNativeScrollY(targetY: Int) {
    isApplyingNativeScroll = true
    try {
      scrollView.scrollTo(0, targetY)
      lastObservedScrollY = targetY
    } finally {
      isApplyingNativeScroll = false
    }
  }

  private fun computeMaxScrollY(): Int {
    val contentChild = if (contentHost.childCount > 0) contentHost.getChildAt(0) else null
    val contentH = max(0, contentChild?.height ?: 0)
    val totalH = topInsetPx + contentH + bottomInsetPx
    return max(0, totalH - scrollView.height)
  }

  private fun distanceFromBottom(scrollY: Int): Int {
    return max(0, computeMaxScrollY() - scrollY)
  }

  private fun isNearBottom(scrollY: Int): Boolean {
    return distanceFromBottom(scrollY) <= nearBottomThresholdPx
  }

  private fun emitPinnedIfChanged(pinned: Boolean) {
    if (lastEmittedPinned == pinned) return
    lastEmittedPinned = pinned
    onPinnedToBottomChange(mapOf("pinned" to pinned))
  }

  // MARK: - Anchor tracking

  private fun findRowListContainer(): ViewGroup? {
    val contentChild = (if (contentHost.childCount > 0) contentHost.getChildAt(0) else null) as? ViewGroup
      ?: return null
    for (i in 0 until contentChild.childCount) {
      val child = contentChild.getChildAt(i)
      if (child is ViewGroup && testIdOf(child) == "chat-row-list") {
        return child
      }
    }
    return contentChild
  }

  private fun captureCurrentAnchor() {
    val rowList = findRowListContainer()
    if (rowList == null || rowList.childCount == 0) {
      anchorViewRef = null
      lastAnchorTopInHost = 0
      return
    }
    val visibleTop = scrollView.scrollY + topInsetPx
    val rowListTopInHost = topInContentHost(rowList)
    val visibleTopInRowList = visibleTop - rowListTopInHost
    val count = rowList.childCount

    // O(log N) binary search over monotonically ordered top-down rows.
    var lo = 0
    var hi = count
    while (lo < hi) {
      val mid = (lo + hi) ushr 1
      val child = rowList.getChildAt(mid)
      if (child.bottom <= visibleTopInRowList + 1) {
        lo = mid + 1
      } else {
        hi = mid
      }
    }
    while (lo < count) {
      val child = rowList.getChildAt(lo)
      if (child.visibility == View.VISIBLE && child.height > 0) {
        anchorViewRef = WeakReference(child)
        lastAnchorTopInHost = rowListTopInHost + child.top
        return
      }
      lo += 1
    }
    anchorViewRef = null
    lastAnchorTopInHost = 0
  }

  private fun isDescendantOfHost(view: View): Boolean {
    var parent = view.parent
    while (parent != null) {
      if (parent === contentHost) return true
      parent = parent.parent
    }
    return false
  }

  private fun topInContentHost(view: View): Int {
    var y = view.top
    var parent = view.parent
    while (parent is View && parent !== contentHost) {
      y += parent.top
      parent = parent.parent
    }
    return y
  }

  private val reactTestIdResId: Int by lazy {
    resources.getIdentifier("react_test_id", "id", context.packageName)
  }

  private fun testIdOf(view: View): String? {
    val directTag = view.tag
    if (directTag is String) return directTag
    val resId = reactTestIdResId
    if (resId != 0) {
      val reactTag = view.getTag(resId)
      if (reactTag is String) return reactTag
    }
    return null
  }

  // MARK: - Scroll events

  private fun scrollPayload(): Map<String, Any> {
    val contentChild = if (contentHost.childCount > 0) contentHost.getChildAt(0) else null
    val contentW = max(scrollView.width, contentChild?.width ?: 0)
    val contentH = max(0, contentChild?.height ?: 0)
    return mapOf(
      "contentOffset" to mapOf(
        "x" to (scrollView.scrollX / density).toDouble(),
        "y" to (scrollView.scrollY / density).toDouble()
      ),
      "contentSize" to mapOf(
        "width" to (contentW / density).toDouble(),
        "height" to (contentH / density).toDouble()
      ),
      "layoutMeasurement" to mapOf(
        "width" to (scrollView.width / density).toDouble(),
        "height" to (scrollView.height / density).toDouble()
      ),
      "timestamp" to System.currentTimeMillis().toDouble()
    )
  }

  private fun handleScrollChanged(scrollY: Int, oldScrollY: Int) {
    if (isApplyingNativeScroll) return
    val userInteracting = isDragging || isFlinging
    if (pinnedToBottom && userInteracting) {
      val movedUp = scrollY < oldScrollY - 1
      val dist = distanceFromBottom(scrollY)
      if ((movedUp && dist > 2 * density) || dist > nearBottomThresholdPx) {
        pinnedToBottom = false
        captureCurrentAnchor()
        emitPinnedIfChanged(false)
      }
    }
    lastObservedScrollY = scrollY

    val now = android.os.SystemClock.uptimeMillis()
    val isNearTop = scrollY < (200f * density).roundToInt()
    val throttleMs = if (topInsetPx > 0 || isNearTop) 16L else 32L
    if (isNearTop != lastEmittedNearTop || (now - lastEmittedScrollTimeMs) >= throttleMs) {
      lastEmittedNearTop = isNearTop
      lastEmittedScrollTimeMs = now
      onChatScroll(scrollPayload())
    }
  }

  private fun settleUserScroll() {
    val near = isNearBottom(scrollView.scrollY)
    if (near && !pinnedToBottom) {
      pinnedToBottom = true
      anchorViewRef = null
      emitPinnedIfChanged(true)
    } else if (!near) {
      captureCurrentAnchor()
    }
    lastEmittedScrollTimeMs = android.os.SystemClock.uptimeMillis()
    onChatScroll(scrollPayload())
  }

  // MARK: - Choreographer Jitter Probe

  fun startJitterProbe(targetTestId: String) {
    stopChoreographerProbe()
    probeTargetId = targetTestId
    probeFound = false
    probeFrameCount = 0
    probeInitialY = null
    probeLastY = null
    probeMinY = null
    probeMaxY = null
    probeMaxFrameDrift = 0f
    probeMaxTotalDrift = 0f
    probeLastScrollY = scrollView.scrollY
    probeMaxOffsetDrift = 0f
    probeActive = true
    Choreographer.getInstance().postFrameCallback(jitterFrameCallback)
  }

  fun stopJitterProbe(): Map<String, Any?> {
    stopChoreographerProbe()
    val report = mapOf<String, Any?>(
      "targetId" to probeTargetId,
      "found" to probeFound,
      "frameCount" to probeFrameCount,
      "initialY" to probeInitialY?.toDouble(),
      "minY" to probeMinY?.toDouble(),
      "maxY" to probeMaxY?.toDouble(),
      "maxFrameToFrameDriftPt" to probeMaxFrameDrift.toDouble(),
      "maxTotalDriftPt" to probeMaxTotalDrift.toDouble(),
      "maxOffsetDriftPt" to probeMaxOffsetDrift.toDouble()
    )
    probeTargetId = ""
    return report
  }

  private fun stopChoreographerProbe() {
    if (probeActive) {
      probeActive = false
      Choreographer.getInstance().removeFrameCallback(jitterFrameCallback)
    }
  }

  private fun sampleJitterFrame() {
    val currentScrollY = scrollView.scrollY
    probeLastScrollY?.let { prev ->
      val diffDp = abs(currentScrollY - prev) / density
      probeMaxOffsetDrift = max(probeMaxOffsetDrift, diffDp)
    }
    probeLastScrollY = currentScrollY

    val target = findDescendantByTestId(contentHost, probeTargetId) ?: return
    val loc = IntArray(2)
    target.getLocationInWindow(loc)
    val screenYDp = loc[1] / density
    probeFound = true
    probeFrameCount += 1
    if (probeInitialY == null) probeInitialY = screenYDp
    probeLastY?.let { prev ->
      probeMaxFrameDrift = max(probeMaxFrameDrift, abs(screenYDp - prev))
    }
    probeInitialY?.let { init ->
      probeMaxTotalDrift = max(probeMaxTotalDrift, abs(screenYDp - init))
    }
    probeLastY = screenYDp
    probeMinY = probeMinY?.let { min(it, screenYDp) } ?: screenYDp
    probeMaxY = probeMaxY?.let { max(it, screenYDp) } ?: screenYDp
  }

  private fun findDescendantByTestId(root: View, targetId: String): View? {
    if (testIdOf(root) == targetId) return root
    if (root is ViewGroup) {
      for (i in 0 until root.childCount) {
        val found = findDescendantByTestId(root.getChildAt(i), targetId)
        if (found != null) return found
      }
    }
    return null
  }

  // MARK: - Fabric-safe ContentHost & Inner ScrollView

  /**
   * Hosts React Native Fabric's ReactViewGroup content child inside ScrollView without ever
   * invoking View.measure(UNSPECIFIED/AT_MOST) or View.layout() on Fabric-owned children
   * (ReactViewGroup.onMeasure asserts MeasureSpec.EXACTLY because SurfaceMountingManager
   * measures and lays out each ReactViewGroup directly).
   */
  private inner class ChatContentHost(context: Context) : FrameLayout(context) {
    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
      val viewportW = MeasureSpec.getSize(widthMeasureSpec)
      val contentChild = if (childCount > 0) getChildAt(0) else null
      val contentW = max(viewportW, contentChild?.width ?: 0)
      val contentH = max(0, contentChild?.height ?: 0)
      val minH = if (MeasureSpec.getMode(heightMeasureSpec) == MeasureSpec.EXACTLY) {
        MeasureSpec.getSize(heightMeasureSpec)
      } else {
        scrollView.measuredHeight
      }
      val hostH = max(minH, topInsetPx + contentH + bottomInsetPx)
      setMeasuredDimension(contentW, hostH)
    }

    override fun onLayout(changed: Boolean, left: Int, top: Int, right: Int, bottom: Int) {
      // Do not overwrite Fabric-owned child layouts; syncContentAndReconcile() applies topInsetPx.
    }
  }

  private inner class ChatInnerScrollView(context: Context) : ScrollView(context) {
    private var didStartDragInGesture = false

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
      val w = MeasureSpec.getSize(widthMeasureSpec)
      val h = MeasureSpec.getSize(heightMeasureSpec)
      setMeasuredDimension(w, h)
      val contentChild = if (contentHost.childCount > 0) contentHost.getChildAt(0) else null
      val contentH = max(0, contentChild?.height ?: 0)
      val hostH = max(h, topInsetPx + contentH + bottomInsetPx)
      contentHost.measure(
        MeasureSpec.makeMeasureSpec(w, MeasureSpec.EXACTLY),
        MeasureSpec.makeMeasureSpec(hostH, MeasureSpec.EXACTLY)
      )
    }

    // Prevent Android focus/selection requests from hijacking timeline scroll position.
    override fun computeScrollDeltaToGetChildRectOnScreen(rect: Rect?): Int = 0

    override fun onInterceptTouchEvent(ev: MotionEvent): Boolean {
      if (!scrollEnabled) return false
      val intercepted = super.onInterceptTouchEvent(ev)
      if (intercepted && !didStartDragInGesture) {
        didStartDragInGesture = true
        isDragging = true
        if (isFlinging) {
          isFlinging = false
          removeCallbacks(flingCheckRunnable)
        }
        onChatScrollBeginDrag(scrollPayload())
      }
      return intercepted
    }

    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(ev: MotionEvent): Boolean {
      if (!scrollEnabled) return false
      when (ev.actionMasked) {
        MotionEvent.ACTION_MOVE -> {
          if (!didStartDragInGesture) {
            didStartDragInGesture = true
            isDragging = true
            if (isFlinging) {
              isFlinging = false
              removeCallbacks(flingCheckRunnable)
            }
            onChatScrollBeginDrag(scrollPayload())
          }
        }
        MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
          val handled = super.onTouchEvent(ev)
          if (didStartDragInGesture) {
            didStartDragInGesture = false
            isDragging = false
            onChatScrollEndDrag(scrollPayload())
            if (!isFlinging) {
              settleUserScroll()
            }
          }
          return handled
        }
      }
      return super.onTouchEvent(ev)
    }

    override fun fling(velocityY: Int) {
      super.fling(velocityY)
      if (!isFlinging) {
        isFlinging = true
        onChatMomentumScrollBegin(scrollPayload())
      }
      lastFlingCheckScrollY = scrollY
      removeCallbacks(flingCheckRunnable)
      postOnAnimation(flingCheckRunnable)
    }

    override fun onScrollChanged(l: Int, t: Int, oldl: Int, oldt: Int) {
      super.onScrollChanged(l, t, oldl, oldt)
      handleScrollChanged(t, oldt)
    }
  }
}
