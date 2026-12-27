package so.stencil.platform;

import static android.view.ViewGroup.LayoutParams.MATCH_PARENT;
import static so.stencil.platform.StencilActivity.nativeWebEvent;
import static so.stencil.platform.StencilActivity.nativeWebSnapshot;

import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.util.AndroidRuntimeException;
import android.util.LongSparseArray;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.webkit.CookieManager;
import android.webkit.RenderProcessGoneDetail;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceError;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebStorage;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.webkit.WebViewDatabase;
import androidx.webkit.Profile;
import androidx.webkit.ProfileStore;
import androidx.webkit.WebStorageCompat;
import androidx.webkit.WebViewCompat;
import androidx.webkit.WebViewFeature;
import java.nio.ByteBuffer;
import java.util.UUID;

/** The activity's embedded pages. All commands and callbacks run on the UI thread. */
final class WebViews {
    // nativeWebEvent kinds.
    private static final int TITLE = 0, URL = 1, PROGRESS = 2, FAILED = 3, GONE = 4,
            HISTORY = 5, FOCUS = 6, PAINTED = 7, SCROLLED = 8, SNAPSHOT_FAILED = 9;
    private static final String TEMPORARY = "stencil-temporary-";
    private static final String[] ALLOWED_PREFIXES = {
        "https://", "http://", "data:text/html,", "data:text/html;"
    };

    private static boolean checkedProfiles;
    private final StencilActivity activity;
    private final LongSparseArray<Page> pages = new LongSparseArray<>();
    private boolean paused;

    WebViews(StencilActivity activity) {
        this.activity = activity;
    }

    // loadUrl bypasses shouldOverrideUrlLoading; enforce the same policy at both entries.
    static boolean allowed(String url) {
        if (url.equalsIgnoreCase("about:blank")) {
            return true;
        }
        for (String prefix : ALLOWED_PREFIXES) {
            if (url.regionMatches(true, 0, prefix, 0, prefix.length())) {
                return true;
            }
        }
        return false;
    }

    private WebView newView() {
        try {
            return new WebView(activity);
        } catch (AndroidRuntimeException | UnsupportedOperationException e) {
            // Missing or disabled system WebView provider, or a device without one.
            return null;
        }
    }

    // Isolate program-chosen URLs from the browser's signed-in cookies.
    private static boolean isolate(WebView view, String name) {
        if (!WebViewFeature.isFeatureSupported(WebViewFeature.MULTI_PROFILE)) {
            return false;
        }
        if (!checkedProfiles) {
            // Clean up any temporary profiles left behind by a previous process crash.
            ProfileStore store = ProfileStore.getInstance();
            for (String old : store.getAllProfileNames()) {
                if (old.startsWith(TEMPORARY)) {
                    store.deleteProfile(old);
                }
            }
            checkedProfiles = true;
        }
        WebViewCompat.setProfile(view, name);
        return true;
    }

    private static void discardProfile(String name) {
        ProfileStore store = ProfileStore.getInstance();
        try {
            store.deleteProfile(name);
        } catch (IllegalStateException inUse) {
            // Some providers retain a destroyed view's profile until exit; wipe it now.
            Profile profile = store.getProfile(name);
            if (WebViewFeature.isFeatureSupported(WebViewFeature.DELETE_BROWSING_DATA)) {
                WebStorageCompat.deleteBrowsingData(profile.getWebStorage(),
                        () -> profile.getCookieManager().flush());
            } else {
                profile.getCookieManager().removeAllCookies(null);
                profile.getWebStorage().deleteAllData();
            }
        }
    }

    /** The layer survives a lost renderer. Reload builds a fresh WebView in its place. */
    private final class Page extends WebViewClient {
        final long id;
        final String profile;
        final WebLayer layer = new WebLayer(activity);
        WebView web;
        String address;
        boolean isolated, scrollbars = true, interactive = true, focusPending, scrollPending;
        float scale;
        double scrollY;

        Page(long id, String url, boolean privatePage) {
            this.id = id;
            profile = privatePage ? TEMPORARY + UUID.randomUUID() : null;
            address = url;
            layer.setVisibility(View.INVISIBLE);
            layer.setDescendantFocusability(ViewGroup.FOCUS_BLOCK_DESCENDANTS);
        }

        private void emit(int kind, String value, double a, double b) {
            nativeWebEvent(id, kind, value, a, b);
        }

        private void emit(int kind, double a) {
            emit(kind, null, a, 0);
        }

        private void fail(String message, int code) {
            emit(FAILED, message, code, 0);
            emit(PROGRESS, 1);
        }

        void load(String url) {
            if (!allowed(url)) {
                fail(null, 0);
                return;
            }
            address = url;
            if (web == null) {
                web = newView();
                if (web == null) {
                    fail(null, 1);
                    return;
                }
                if (profile != null && !(isolated = isolate(web, profile))) {
                    web.destroy();
                    web = null;
                    fail(null, 2);
                    return;
                }
                attach(web);
            }
            web.loadUrl(url);
        }

        private void attach(WebView view) {
            WebSettings s = view.getSettings();
            s.setAllowFileAccess(false);
            s.setAllowContentAccess(false);
            s.setJavaScriptEnabled(true);
            s.setDomStorageEnabled(true);
            s.setUseWideViewPort(true);
            s.setLoadWithOverviewMode(true);
            s.setBuiltInZoomControls(true);
            s.setDisplayZoomControls(false);
            view.setWebViewClient(this);
            view.setWebChromeClient(new WebChromeClient() {
                @Override
                public void onReceivedTitle(WebView src, String title) {
                    if (src == web) emit(TITLE, title == null ? "" : title, 0, 0);
                }

                @Override
                public void onProgressChanged(WebView src, int progress) {
                    if (src == web) emit(PROGRESS, progress / 100.0);
                }
            });
            view.setDownloadListener((url, agent, disp, mime, len) -> {
                if (view == web) fail(null, 0);
            });
            view.setOnFocusChangeListener((v, focused) -> {
                if (v == web) emit(FOCUS, focused ? 1 : 0);
            });
            view.setOnTouchListener((v, event) -> {
                if (event.getActionMasked() == MotionEvent.ACTION_DOWN) v.requestFocus();
                return false; // WebView handles selection, scroll, and pinch.
            });
            scale = view.getResources().getDisplayMetrics().density;
            scrollY = 0;
            view.setOnScrollChangeListener((v, x, y, oldX, oldY) -> {
                if (v == web && y != oldY && !scrollPending) {
                    scrollPending = true;
                    v.postOnAnimation(reportScroll);
                }
            });
            applyScrollbars();
            layer.addView(view, MATCH_PARENT, MATCH_PARENT);
            if (paused) view.onPause();
            updateFocus();
        }

        void applyScrollbars() {
            if (web != null) {
                web.setVerticalScrollBarEnabled(scrollbars);
                web.setHorizontalScrollBarEnabled(scrollbars);
            }
        }

        void updateFocus() {
            boolean enabled = interactive && layer.getVisibility() == View.VISIBLE;
            layer.setDescendantFocusability(enabled ? ViewGroup.FOCUS_AFTER_DESCENDANTS
                    : ViewGroup.FOCUS_BLOCK_DESCENDANTS);
            if (!enabled) {
                layer.clearFocus();
            } else if (focusPending && web != null) {
                focusPending = false;
                web.requestFocus();
            }
        }

        void release() {
            if (web == null) return;
            layer.clearFocus();
            WebView old = web;
            web = null;
            old.removeCallbacks(reportScroll);
            scrollPending = false;
            layer.removeView(old);
            old.destroy();
        }

        void close() {
            release();
            layer.detach();
            if (isolated) {
                // Let WebView's queued destruction run before discarding its profile.
                activity.surfaceStack.post(() -> discardProfile(profile));
            }
        }

        @Override
        public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
            if (allowed(request.getUrl().toString())) return false;
            if (view == web && request.isForMainFrame()) fail(null, 0);
            return true;
        }

        @Override
        public void onReceivedError(WebView view, WebResourceRequest req, WebResourceError err) {
            if (view == web && req.isForMainFrame()) fail(err.getDescription().toString(), 0);
        }

        @Override
        public boolean onRenderProcessGone(WebView view, RenderProcessGoneDetail detail) {
            if (view == web) {
                release();
                emit(HISTORY, 0);
                emit(GONE, detail.didCrash() ? 1 : 0);
            }
            return true;
        }

        @Override
        public void doUpdateVisitedHistory(WebView view, String url, boolean reload) {
            if (view == web) {
                address = url;
                emit(URL, url, 0, 0);
                emit(HISTORY, null, view.canGoBack() ? 1 : 0, view.canGoForward() ? 1 : 0);
            }
        }

        @Override
        public void onPageCommitVisible(WebView view, String url) {
            if (view == web) emit(PAINTED, 0);
        }

        @Override
        public void onScaleChanged(WebView view, float oldScale, float newScale) {
            if (view == web) scale = newScale;
        }

        private final Runnable reportScroll = () -> {
            scrollPending = false;
            if (web == null) return;
            double y = web.getScrollY() / (double) scale;
            if (Math.abs(y - scrollY) >= 1) {
                emit(SCROLLED, null, y, y > scrollY ? 1 : 0);
                scrollY = y;
            }
        };
    }

    void create(long id, String url, boolean privatePage) {
        Page page = new Page(id, url, privatePage);
        pages.put(id, page);
        page.load(url);
    }

    void navigate(long id, String url) {
        Page page = pages.get(id);
        if (page != null) page.load(url);
    }

    void go(long id, int nav) {
        Page page = pages.get(id);
        if (page == null) return;
        if (page.web == null) {
            if (nav == 2) page.load(page.address);
            return;
        }
        switch (nav) {
            case 0: page.web.goBack(); break;
            case 1: page.web.goForward(); break;
            case 2: page.web.reload(); break;
            case 3:
                page.web.stopLoading();
                page.emit(PROGRESS, 1);
                break;
        }
    }

    void visible(long id, boolean on) {
        Page page = pages.get(id);
        if (page == null) return;
        if (!on) page.focusPending = false;
        page.layer.setVisibility(on ? View.VISIBLE : View.INVISIBLE);
        page.updateFocus();
    }

    void focus(long id, boolean on) {
        Page page = pages.get(id);
        if (page == null) return;
        // A click activating a passive page can precede its next placement.
        page.focusPending = on;
        if (on) page.updateFocus();
        else page.layer.clearFocus();
    }

    void place(long id, int x, int y, int width, int height, float[] look) {
        Page page = pages.get(id);
        if (page == null) return;
        page.layer.place(x, y, width, height, look);
        if (look != null) {
            page.interactive = look[1] != 0;
            page.scrollbars = look[3] != 0;
            page.applyScrollbars();
            page.updateFocus();
        }
    }

    void order(long[] ids) {
        for (long id : ids) {
            Page page = pages.get(id);
            if (page != null) page.layer.bringToFront();
        }
    }

    void destroy(long id) {
        Page page = pages.get(id);
        if (page != null) {
            pages.remove(id);
            page.close();
        }
    }

    void destroyAll() {
        for (int i = 0; i < pages.size(); i++) pages.valueAt(i).close();
        pages.clear();
    }

    void setPaused(boolean paused) {
        this.paused = paused;
        for (int i = 0; i < pages.size(); i++) {
            WebView web = pages.valueAt(i).web;
            if (web != null) {
                if (paused) web.onPause();
                else web.onResume();
            }
        }
    }

    void clearData() {
        if (WebView.getCurrentWebViewPackage() == null) return;
        CookieManager.getInstance().removeAllCookies(null);
        WebStorage.getInstance().deleteAllData();
        WebViewDatabase.getInstance(activity).clearHttpAuthUsernamePassword();
        // clearCache affects the calling view's profile.
        for (int i = 0; i < pages.size(); i++) {
            Page page = pages.valueAt(i);
            if (page.web != null && page.profile == null) {
                page.web.clearCache(true);
                return;
            }
        }
        WebView temporary = newView();
        if (temporary != null) {
            temporary.clearCache(true);
            temporary.destroy();
        }
    }

    void snapshot(long id) {
        Page page = pages.get(id);
        WebView web = page == null ? null : page.web;
        if (web == null || web.getWidth() == 0 || web.getHeight() == 0) {
            nativeWebEvent(id, SNAPSHOT_FAILED, null, 0, 0);
            return;
        }
        // ARGB_8888's raw bytes are premultiplied RGBA, unlike getPixels().
        int width = web.getWidth(), height = web.getHeight();
        Bitmap bitmap = null;
        try {
            bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888);
            Canvas canvas = new Canvas(bitmap);
            canvas.translate(-web.getScrollX(), -web.getScrollY());
            web.draw(canvas);
            ByteBuffer pixels = ByteBuffer.allocate(bitmap.getByteCount());
            bitmap.copyPixelsToBuffer(pixels);
            nativeWebSnapshot(id, width, height, pixels.array());
        } catch (IllegalArgumentException | IllegalStateException | OutOfMemoryError e) {
            nativeWebEvent(id, SNAPSHOT_FAILED, null, 0, 0);
        } finally {
            if (bitmap != null) bitmap.recycle();
        }
    }
}
