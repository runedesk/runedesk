package app.runedesk.mobile;

import android.app.AlertDialog;
import android.app.KeyguardManager;
import android.app.NativeActivity;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.content.res.Configuration;
import android.database.Cursor;
import android.graphics.Insets;
import android.hardware.biometrics.BiometricManager.Authenticators;
import android.hardware.biometrics.BiometricPrompt;
import android.net.Uri;
import android.os.Bundle;
import android.os.CancellationSignal;
import android.os.Environment;
import android.provider.OpenableColumns;
import android.system.ErrnoException;
import android.system.Os;
import android.text.InputType;
import android.view.KeyEvent;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager.LayoutParams;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;

/**
 * Does for RuneDesk what Android only lets Java do. Everything else is in Rust, and
 * {@code src/platform/phone/android.rs} has the other half of this. It calls the methods here from
 * threads of its own.
 */
public final class MainActivity extends NativeActivity {
    private static final int CHOOSE = 1;
    /** Where Android 14 and later keep the certificates that every program trusts. */
    private static final String CERTIFICATES = "/apex/com.android.conscrypt/cacerts";
    private static final String OLDER_CERTIFICATES = "/system/etc/security/cacerts";

    private View keyboard;
    /** Where the copy of a chosen file goes. */
    private String copies;
    private volatile boolean hasFailed;

    static {
        System.loadLibrary("runedesk");
    }

    private static native void typed(String text);

    private static native void composing(String text);

    private static native void pressed(int key);

    private static native void covered(int left, int top, int right, int bottom);

    private static native void darkened(boolean isDark);

    private static native void chosen(String path);

    private static native void verified(int code, String message);

    // Android 15 draws behind its bars by itself, and older ones have to be told.
    @SuppressWarnings("deprecation")
    @Override
    protected void onCreate(Bundle state) {
        // Rust looks for them there, and starts inside of the next call.
        boolean isRecent = new File(CERTIFICATES).isDirectory();
        try {
            Os.setenv("HOME", getFilesDir().getPath(), true);
            Os.setenv("TMPDIR", getCacheDir().getPath(), true);
            Os.setenv("SSL_CERT_DIR", isRecent ? CERTIFICATES : OLDER_CERTIFICATES, true);
        } catch (ErrnoException error) {
            throw new IllegalStateException(error);
        }
        tellTheme(getResources().getConfiguration());
        // What it saved was for a program that has ended since.
        super.onCreate(null);
        // A native activity opens the keyboard at the start, whatever the manifest says.
        getWindow().setSoftInputMode(
                LayoutParams.SOFT_INPUT_STATE_HIDDEN | LayoutParams.SOFT_INPUT_ADJUST_RESIZE);
        getWindow().setDecorFitsSystemWindows(false);
        getWindow().getAttributes().layoutInDisplayCutoutMode =
                LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS;
        keyboard = new Keyboard();
        addContentView(keyboard, new LayoutParams(1, 1));
        keyboard.requestFocus();
        getWindow().getDecorView().setOnApplyWindowInsetsListener((view, insets) -> {
            int types = WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout();
            Insets edges = insets.getInsets(types | WindowInsets.Type.ime());
            covered(edges.left, edges.top, edges.right, edges.bottom);
            return insets;
        });
    }

    @Override
    public void onConfigurationChanged(Configuration configuration) {
        super.onConfigurationChanged(configuration);
        tellTheme(configuration);
    }

    private static void tellTheme(Configuration configuration) {
        int night = configuration.uiMode & Configuration.UI_MODE_NIGHT_MASK;
        darkened(night == Configuration.UI_MODE_NIGHT_YES);
    }

    /** The Rust side can only start once in the life of a process. */
    @Override
    protected void onDestroy() {
        if (isChangingConfigurations()) {
            startActivity(Intent.makeRestartActivityTask(getComponentName()));
        }
        System.exit(0);
    }

    void setDark(boolean isDark) {
        int light = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
        runOnUiThread(() ->
                getWindow().getInsetsController().setSystemBarsAppearance(isDark ? 0 : light, light));
    }

    void showKeyboard(boolean isShown) {
        runOnUiThread(() -> {
            InputMethodManager manager = getSystemService(InputMethodManager.class);
            if (isShown) {
                keyboard.requestFocus();
                manager.showSoftInput(keyboard, 0);
            } else {
                manager.hideSoftInputFromWindow(keyboard.getWindowToken(), 0);
            }
        });
    }

    void copy(String text) {
        runOnUiThread(() ->
                getSystemService(ClipboardManager.class)
                        .setPrimaryClip(ClipData.newPlainText("RuneDesk", text)));
    }

    String paste() {
        ClipData clip = getSystemService(ClipboardManager.class).getPrimaryClip();
        if (clip == null || clip.getItemCount() == 0) {
            return null;
        }
        return clip.getItemAt(0).coerceToText(this).toString();
    }

    void leave() {
        runOnUiThread(() -> moveTaskToBack(true));
    }

    String downloads() {
        return Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS)
                .getPath();
    }

    /** The Rust side calls this when it ends. Why it did stays until someone has read it. */
    @Override
    public void finish() {
        if (!hasFailed) {
            super.finish();
        }
    }

    void fail(String reason) {
        hasFailed = true;
        runOnUiThread(() ->
                new AlertDialog.Builder(this)
                        .setTitle("RuneDesk has a problem")
                        .setMessage(reason)
                        .setPositiveButton("Close", null)
                        .setOnDismissListener(dialog -> finishAndRemoveTask())
                        .show());
    }

    void choose(String folder) {
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT)
                .addCategory(Intent.CATEGORY_OPENABLE)
                .setType("*/*");
        runOnUiThread(() -> {
            copies = folder;
            try {
                startActivityForResult(intent, CHOOSE);
            } catch (ActivityNotFoundException error) {
                chosen(null);
            }
        });
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        if (request != CHOOSE) {
            return;
        }
        Uri file = result == RESULT_OK && data != null ? data.getData() : null;
        if (file == null) {
            chosen(null);
            return;
        }
        // It can be large, or still have to come from the network.
        new Thread(() -> chosen(copyOf(file, copies))).start();
    }

    private String copyOf(Uri file, String folder) {
        String name = nameOf(file).replace('/', '_');
        try (InputStream content = getContentResolver().openInputStream(file)) {
            // One folder for each, so that the name can stay as it is.
            Files.createDirectories(new File(folder).toPath());
            File place = Files.createTempDirectory(new File(folder).toPath(), "").toFile();
            File copy = new File(place, name);
            Files.copy(content, copy.toPath(), StandardCopyOption.REPLACE_EXISTING);
            return copy.getPath();
        } catch (IOException | RuntimeException error) {
            // Whatever has the file can fail in any way it likes.
            error.printStackTrace();
            return null;
        }
    }

    private String nameOf(Uri file) {
        String[] columns = {OpenableColumns.DISPLAY_NAME};
        try (Cursor cursor = getContentResolver().query(file, columns, null, null, null)) {
            if (cursor != null && cursor.moveToFirst() && cursor.getString(0) != null) {
                return cursor.getString(0);
            }
        }
        return "file";
    }

    boolean canVerify() {
        return getSystemService(KeyguardManager.class).isDeviceSecure();
    }

    void verify(String reason) {
        BiometricPrompt.AuthenticationCallback answer = new BiometricPrompt.AuthenticationCallback() {
            @Override
            public void onAuthenticationSucceeded(BiometricPrompt.AuthenticationResult result) {
                verified(0, "");
            }

            @Override
            public void onAuthenticationError(int code, CharSequence message) {
                verified(code, message.toString());
            }
        };
        runOnUiThread(() ->
                new BiometricPrompt.Builder(this)
                        .setTitle(reason)
                        .setAllowedAuthenticators(
                                Authenticators.BIOMETRIC_WEAK | Authenticators.DEVICE_CREDENTIAL)
                        .build()
                        .authenticate(new CancellationSignal(), getMainExecutor(), answer));
    }

    /**
     * What the keyboard on the screen types into. Rust draws the text, so nobody sees this.
     * Letters go straight to it, because the keys of a native activity only know those of a
     * keyboard for English.
     */
    private final class Keyboard extends View {
        Keyboard() {
            super(MainActivity.this);
            setFocusable(true);
            setFocusableInTouchMode(true);
        }

        /**
         * Keys of a real keyboard go straight to Rust. The app of the one on the screen keeps some
         * of them and hands back others, which would arrive in another order.
         */
        @Override
        public boolean onKeyPreIme(int code, KeyEvent key) {
            if (key.isSystem()) {
                return false;
            }
            getSystemService(InputMethodManager.class)
                    .dispatchKeyEventFromInputMethod(this, withoutAlt(key));
            return true;
        }

        /** The left Alt belongs to the program. Together with it, Android knows no letter. */
        private KeyEvent withoutAlt(KeyEvent key) {
            int held = key.getMetaState() & ~(KeyEvent.META_ALT_LEFT_ON | KeyEvent.META_ALT_ON);
            return new KeyEvent(
                    key.getDownTime(), key.getEventTime(), key.getAction(), key.getKeyCode(),
                    key.getRepeatCount(), KeyEvent.normalizeMetaState(held), key.getDeviceId(),
                    key.getScanCode(), key.getFlags(), key.getSource());
        }

        @Override
        public boolean onCheckIsTextEditor() {
            return true;
        }

        @Override
        public InputConnection onCreateInputConnection(EditorInfo info) {
            // Passwords and commands are none of its business, and must not be corrected.
            info.inputType = InputType.TYPE_CLASS_TEXT
                    | InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
                    | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
            info.imeOptions = EditorInfo.IME_ACTION_NONE
                    | EditorInfo.IME_FLAG_NO_EXTRACT_UI
                    | EditorInfo.IME_FLAG_NO_FULLSCREEN
                    | EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING;
            return new Typing(this);
        }
    }

    private static final class Typing extends BaseInputConnection {
        /** What Rust shows as unfinished. */
        private String unfinished = "";

        Typing(View view) {
            super(view, false);
        }

        private void compose(String text) {
            if (!text.equals(unfinished)) {
                composing(text);
            }
            unfinished = text;
        }

        @Override
        public boolean commitText(CharSequence text, int cursor) {
            compose("");
            typed(text.toString());
            return true;
        }

        @Override
        public boolean setComposingText(CharSequence text, int cursor) {
            compose(text.toString());
            return true;
        }

        @Override
        public boolean finishComposingText() {
            String text = unfinished;
            compose("");
            typed(text);
            return true;
        }

        @Override
        public boolean deleteSurroundingText(int before, int after) {
            for (int count = 0; count < before; count++) {
                pressed(KeyEvent.KEYCODE_DEL);
            }
            for (int count = 0; count < after; count++) {
                pressed(KeyEvent.KEYCODE_FORWARD_DEL);
            }
            return true;
        }

        @Override
        public boolean performEditorAction(int action) {
            pressed(KeyEvent.KEYCODE_ENTER);
            return true;
        }

        @Override
        public boolean sendKeyEvent(KeyEvent event) {
            if (event.getAction() != KeyEvent.ACTION_DOWN) {
                return true;
            }
            int letter = event.getUnicodeChar();
            if (letter >= ' ') {
                typed(new String(Character.toChars(letter)));
            } else {
                pressed(event.getKeyCode());
            }
            return true;
        }
    }
}
