package re.leto.app;

import android.app.Activity;
import android.content.Context;
import android.os.Build;
import android.text.Editable;
import android.text.InputType;
import android.text.Selection;
import android.util.Log;
import android.view.Display;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;

/**
 * What a stream asks of Android's window, which Android only takes on the
 * thread that draws its windows: the app itself is Rust on a thread of its
 * own, and calls these.
 */
public final class Screen {
    private static final String TAG = "leto";

    private Screen() {}

    /**
     * Hides the status bar, the navigation bar and a desktop's taskbar and
     * window header while {@code hide}, so that the whole screen is the
     * PC's and its edges are not Android's. A swipe from an edge shows them
     * for a moment.
     */
    public static void bars(final Activity activity, final boolean hide) {
        activity.runOnUiThread(new Runnable() {
            @Override
            public void run() {
                try {
                    Window window = activity.getWindow();
                    if (Build.VERSION.SDK_INT >= 30) {
                        WindowInsetsController bars = window.getInsetsController();
                        if (bars == null) {
                            Log.w(TAG, "the window has nothing to hide Android's bars with");
                            return;
                        }
                        if (hide) {
                            bars.setSystemBarsBehavior(
                                    WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
                            bars.hide(WindowInsets.Type.systemBars());
                        } else {
                            bars.show(WindowInsets.Type.systemBars());
                        }
                    } else {
                        legacy(window.getDecorView(), hide);
                    }
                    Log.i(TAG, hide ? "Android's bars are hidden" : "Android's bars are back");
                } catch (RuntimeException error) {
                    Log.w(TAG, "Android's bars stay as they are: " + error);
                }
            }
        });
    }

    @SuppressWarnings("deprecation")
    private static void legacy(View view, boolean hide) {
        view.setSystemUiVisibility(hide
                ? View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                        | View.SYSTEM_UI_FLAG_FULLSCREEN
                        | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                        | View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                : View.SYSTEM_UI_FLAG_VISIBLE);
    }

    /**
     * Asks for Android's own keyboard shortcuts while {@code on} (the
     * Windows key, Alt+Tab), which then reach the window as any key does,
     * and gives them back when not. Android 16's second quarterly release
     * has this; earlier ones keep their shortcuts.
     */
    public static void keys(final Activity activity, final boolean on) {
        activity.runOnUiThread(new Runnable() {
            @Override
            public void run() {
                try {
                    Window window = activity.getWindow();
                    WindowManager.LayoutParams attributes = window.getAttributes();
                    // Looked up by name: the app is also built with, and
                    // runs on, versions of Android that do not have it.
                    WindowManager.LayoutParams.class
                            .getMethod("setKeyboardCaptureEnabled", boolean.class)
                            .invoke(attributes, on);
                    window.setAttributes(attributes);
                    Log.i(TAG, on
                            ? "Android's own keyboard shortcuts are asked for the PC"
                            : "Android's own keyboard shortcuts are given back");
                } catch (ReflectiveOperationException | RuntimeException error) {
                    Log.i(TAG, "Android keeps its own keyboard shortcuts: " + error);
                }
            }
        });
    }

    /**
     * Keeps the mouse for the window while {@code keep}: Android's pointer
     * leaves the screen, and the mouse tells how far it moved rather than
     * where a pointer is, which is what a game on the PC wants. Android
     * lets go of it by itself when the window is no longer in front.
     */
    public static void pointer(final Activity activity, final boolean keep) {
        activity.runOnUiThread(new Runnable() {
            @Override
            public void run() {
                try {
                    Window window = activity.getWindow();
                    View view = window.getCurrentFocus();
                    if (view == null) {
                        view = window.getDecorView();
                    }
                    if (keep) {
                        view.setFocusable(true);
                        view.requestFocus();
                        view.requestPointerCapture();
                    } else {
                        view.releasePointerCapture();
                    }
                    Log.i(TAG, keep ? "the mouse is asked for the window" : "the mouse is given back");
                } catch (RuntimeException error) {
                    Log.w(TAG, "Android keeps its pointer: " + error);
                }
            }
        });
    }

    /**
     * Asks Android, while {@code fastest}, to show the window's screen in
     * the fastest of its modes that has the pixels of the one it is in: a
     * monitor that shows 144 pictures a second is often left at 60. Android
     * goes back to its own choice when not, and may not listen at all.
     */
    public static void pace(final Activity activity, final boolean fastest) {
        activity.runOnUiThread(new Runnable() {
            @Override
            public void run() {
                try {
                    Window window = activity.getWindow();
                    WindowManager.LayoutParams attributes = window.getAttributes();
                    if (!fastest) {
                        if (attributes.preferredDisplayModeId == 0) {
                            return;
                        }
                        attributes.preferredDisplayModeId = 0;
                        window.setAttributes(attributes);
                        Log.i(TAG, "the screen's mode is Android's choice again");
                        return;
                    }
                    // Before Android 11 an activity does not say which
                    // screen it is on, and was on the phone's own.
                    Display display = Build.VERSION.SDK_INT >= 30 ? activity.getDisplay() : null;
                    if (display == null) {
                        return;
                    }
                    Display.Mode now = display.getMode();
                    Display.Mode best = now;
                    StringBuilder all = new StringBuilder();
                    for (Display.Mode mode : display.getSupportedModes()) {
                        all.append(' ').append(mode.getPhysicalWidth()).append('x')
                                .append(mode.getPhysicalHeight()).append('@')
                                .append(mode.getRefreshRate());
                        if (mode.getPhysicalWidth() == now.getPhysicalWidth()
                                && mode.getPhysicalHeight() == now.getPhysicalHeight()
                                && mode.getRefreshRate() > best.getRefreshRate()) {
                            best = mode;
                        }
                    }
                    attributes.preferredDisplayModeId = best.getModeId();
                    window.setAttributes(attributes);
                    Log.i(TAG, "screen " + display.getDisplayId() + " is at "
                            + now.getRefreshRate() + " pictures a second and asked for "
                            + best.getRefreshRate() + "; its modes:" + all);
                } catch (RuntimeException error) {
                    Log.w(TAG, "the screen keeps its mode: " + error);
                }
            }
        });
    }

    /**
     * Keeps the screen on while {@code awake}, as for a film: a game played
     * with a gamepad, or a PC only watched, gives Android no touch to keep
     * it lit. Android lets it sleep again when not, or when the window is
     * no longer shown.
     */
    public static void awake(final Activity activity, final boolean awake) {
        activity.runOnUiThread(new Runnable() {
            @Override
            public void run() {
                try {
                    Window window = activity.getWindow();
                    if (awake) {
                        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
                    } else {
                        window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
                    }
                    Log.i(TAG, awake ? "the screen is kept on" : "the screen may sleep again");
                } catch (RuntimeException error) {
                    Log.w(TAG, "the screen may sleep: " + error);
                }
            }
        });
    }

    /**
     * What the keyboard on the screen typed since {@link #typed()} was last
     * called: characters, {@code '\b'} for a character rubbed out and
     * {@code '\n'} for the keyboard's own Enter (Done, Go, Next).
     */
    private static final StringBuilder TYPED = new StringBuilder();

    /** The field the keyboard types into while it is shown, else null. */
    private static Field field;

    /**
     * Shows Android's keyboard on the screen while {@code typing}, for a
     * text field of the app, and hides it when not. The app draws its own
     * fields, which Android does not know of: the window's own view says it
     * takes no text, and a Fire TV's keyboard then never shows. So an
     * invisible view of a pixel that says it takes text gets the focus, the
     * keyboard types into it, and the app reads what was typed with
     * {@link #typed()}. The keys of a remote, a gamepad or a keyboard still
     * reach the app first, as before: the activity takes every input event
     * of its window.
     */
    public static void typing(final Activity activity, final boolean typing) {
        activity.runOnUiThread(new Runnable() {
            @Override
            public void run() {
                try {
                    InputMethodManager keyboards = (InputMethodManager)
                            activity.getSystemService(Context.INPUT_METHOD_SERVICE);
                    if (typing) {
                        if (field == null) {
                            // Nothing typed for a field left before counts
                            // for this one.
                            typed();
                            field = new Field(activity);
                            activity.addContentView(field, new ViewGroup.LayoutParams(1, 1));
                        }
                        field.requestFocus();
                        boolean shown = keyboards != null && keyboards.showSoftInput(field, 0);
                        Log.i(TAG, "the keyboard on the screen is asked for: "
                                + (shown ? "shown" : "Android said no for now"));
                    } else if (field != null) {
                        if (keyboards != null) {
                            keyboards.hideSoftInputFromWindow(field.getWindowToken(), 0);
                        }
                        ViewGroup parent = (ViewGroup) field.getParent();
                        if (parent != null) {
                            parent.removeView(field);
                        }
                        field = null;
                        Log.i(TAG, "the keyboard on the screen is put away");
                    }
                } catch (RuntimeException error) {
                    Log.w(TAG, "the keyboard on the screen stays as it is: " + error);
                }
            }
        });
    }

    /** Takes what the keyboard on the screen typed since the last call. */
    public static String typed() {
        synchronized (TYPED) {
            String typed = TYPED.toString();
            TYPED.setLength(0);
            return typed;
        }
    }

    private static void type(CharSequence text) {
        synchronized (TYPED) {
            TYPED.append(text);
        }
    }

    /**
     * The most characters one call rubs out. A keyboard may ask for far
     * more than a field holds: a Fire TV's asks for everything before the
     * cursor with a count of two thousand million, and the app ran out of
     * memory writing that many rub-outs.
     */
    static final int MOST_RUBBED_OUT = 4096;

    private static void rubOut(int count) {
        count = Math.min(count, MOST_RUBBED_OUT);
        synchronized (TYPED) {
            for (int i = 0; i < count; i++) {
                TYPED.append('\b');
            }
        }
    }

    /** The view of a pixel that a keyboard on the screen types into. */
    private static final class Field extends View {
        Field(Context context) {
            super(context);
            setFocusable(true);
            setFocusableInTouchMode(true);
        }

        @Override
        public boolean onCheckIsTextEditor() {
            return true;
        }

        @Override
        public InputConnection onCreateInputConnection(EditorInfo info) {
            info.inputType = InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
            info.imeOptions = EditorInfo.IME_ACTION_DONE;
            return new Typing(this);
        }
    }

    /**
     * Passes what a keyboard does on to the app. Its text is kept too, so a
     * keyboard that fills the screen, as a television's does, shows what was
     * typed. Words a keyboard is still composing are typed as they change.
     */
    private static final class Typing extends BaseInputConnection {
        /** The length of the word being composed, already typed. */
        private int composing;

        Typing(View view) {
            super(view, true);
        }

        /**
         * How many characters of the app's field a keyboard's
         * {@code deleteSurroundingText} rubs out. One is one, even with
         * nothing kept here: the field may hold text typed before the
         * keyboard showed. More is at most what this connection holds before
         * its cursor, which is what the keyboard sees: a Fire TV's keyboard
         * asks for {@link Integer#MAX_VALUE} to mean all of it.
         */
        static int rubbedOut(int before, Editable kept) {
            if (before <= 1) {
                return Math.max(before, 0);
            }
            if (kept == null) {
                return 0;
            }
            int cursor = Selection.getSelectionStart(kept);
            if (cursor < 0 || cursor > kept.length()) {
                cursor = kept.length();
            }
            int held = Character.codePointCount(kept, 0, cursor);
            return Math.min(before, held);
        }

        @Override
        public boolean commitText(CharSequence text, int newCursorPosition) {
            rubOut(composing);
            composing = 0;
            type(text);
            return super.commitText(text, newCursorPosition);
        }

        @Override
        public boolean setComposingText(CharSequence text, int newCursorPosition) {
            rubOut(composing);
            composing = Character.codePointCount(text, 0, text.length());
            type(text);
            return super.setComposingText(text, newCursorPosition);
        }

        @Override
        public boolean finishComposingText() {
            composing = 0;
            return super.finishComposingText();
        }

        @Override
        public boolean deleteSurroundingText(int before, int after) {
            rubOut(rubbedOut(before, getEditable()));
            return super.deleteSurroundingText(before, after);
        }

        @Override
        public boolean performEditorAction(int action) {
            type("\n");
            return true;
        }

        @Override
        public boolean sendKeyEvent(KeyEvent event) {
            // Some keyboards send keys rather than text: Delete when there is
            // nothing left to rub out in the field, Enter, digits.
            if (event.getAction() != KeyEvent.ACTION_DOWN) {
                return true;
            }
            switch (event.getKeyCode()) {
                case KeyEvent.KEYCODE_DEL:
                    rubOut(1);
                    break;
                case KeyEvent.KEYCODE_ENTER:
                case KeyEvent.KEYCODE_NUMPAD_ENTER:
                    type("\n");
                    break;
                default:
                    int character = event.getUnicodeChar();
                    if (character != 0) {
                        type(String.valueOf((char) character));
                    }
                    break;
            }
            return true;
        }
    }
}
