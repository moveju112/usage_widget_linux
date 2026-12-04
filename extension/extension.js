import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import St from 'gi://St';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

// GJS caches modules by URI, so every load imports the panel from a fresh copy of the files on disk.
// Keep this loader small: a running session only picks up changes to this file after a new login.
const copied = name => name.endsWith('.js') || name === 'stylesheet.css';
const prefix = 'ai-usage-tray-';

export default class AIUsageTray extends Extension {
    enable() {
        this._generation = 0;
        this._clean();
        this._load().catch(error => logError(error, 'AI Usage Tray'));
    }

    disable() {
        this._generation++;
        if (this._idle) GLib.source_remove(this._idle);
        this._idle = 0;
        this._panel?.disable();
        this._panel = null;
        this._remove(this._copy);
        this._copy = null;
    }

    _snapshot() {
        const target = Gio.File.new_for_path(GLib.build_filenamev([GLib.get_user_runtime_dir(),
            prefix + GLib.uuid_string_random()]));
        target.make_directory(null);
        const files = this.dir.enumerate_children('standard::name,standard::type', Gio.FileQueryInfoFlags.NOFOLLOW_SYMLINKS, null);
        try {
            for (let info; (info = files.next_file(null));) {
                const name = info.get_name();
                if (info.get_file_type() === Gio.FileType.REGULAR && copied(name))
                    this.dir.get_child(name).copy(target.get_child(name), Gio.FileCopyFlags.NONE, null, null);
            }
        } catch (error) {
            this._remove(target);
            throw error;
        } finally {
            files.close(null);
        }
        return target;
    }

    // Copies left by a Shell that ended without disabling the extension.
    _clean() {
        try {
            const runtime = Gio.File.new_for_path(GLib.get_user_runtime_dir());
            const dirs = runtime.enumerate_children('standard::name,standard::type', Gio.FileQueryInfoFlags.NOFOLLOW_SYMLINKS, null);
            for (let info; (info = dirs.next_file(null));) {
                if (info.get_file_type() === Gio.FileType.DIRECTORY && info.get_name().startsWith(prefix))
                    this._remove(runtime.get_child(info.get_name()));
            }
            dirs.close(null);
        } catch (error) {
            logError(error, 'AI Usage Tray');
        }
    }

    _remove(dir) {
        if (!dir) return;
        try {
            const files = dir.enumerate_children('standard::name', Gio.FileQueryInfoFlags.NOFOLLOW_SYMLINKS, null);
            for (let info; (info = files.next_file(null));) dir.get_child(info.get_name()).delete(null);
            files.close(null);
            dir.delete(null);
        } catch (error) {
            logError(error, 'AI Usage Tray');
        }
    }

    async _load() {
        const generation = ++this._generation;
        const copy = this._snapshot();
        let module;
        try {
            module = await import(copy.get_child('panel.js').get_uri());
        } catch (error) {
            this._remove(copy);
            throw error;
        }
        if (generation !== this._generation) {
            this._remove(copy);
            return;
        }
        // gnome-extensions info and the update check read the version of the code now running.
        const extension = Main.extensionManager.lookup(this.uuid);
        const [, bytes] = this.dir.get_child('metadata.json').load_contents(null);
        const metadata = JSON.parse(new TextDecoder().decode(bytes));
        Object.assign(this.metadata, metadata);
        Object.assign(extension.metadata, metadata);
        // The Shell reloads extension.stylesheet whenever the theme changes, so point it at the copy.
        const theme = St.ThemeContext.get_for_stage(global.stage).get_theme();
        const stylesheet = copy.get_child('stylesheet.css');
        if (extension.stylesheet) theme.unload_stylesheet(extension.stylesheet);
        theme.load_stylesheet(stylesheet);
        extension.stylesheet = stylesheet;
        this._panel?.disable();
        this._remove(this._copy);
        this._copy = copy;
        this._panel = new module.Panel(this, () => this._reload());
        this._panel.enable();
    }

    // Called from the panel's own handlers, so the swap waits until they return.
    _reload() {
        if (this._idle) return;
        this._idle = GLib.idle_add(GLib.PRIORITY_DEFAULT, () => {
            this._idle = 0;
            this._load().catch(error => {
                logError(error, 'AI Usage Tray');
                this._panel?.reloadFailed(error);
            });
            return GLib.SOURCE_REMOVE;
        });
    }
}
