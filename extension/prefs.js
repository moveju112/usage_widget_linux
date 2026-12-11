import Adw from 'gi://Adw';
import Gio from 'gi://Gio';
import {addEventSource} from './eventPrefs.js';
import Gtk from 'gi://Gtk';
import {ExtensionPreferences} from 'resource:///org/gnome/Shell/Extensions/js/extensions/prefs.js';
import {panelStyles, detailStyles} from './display.js';

import {actionPath, openScheduleWindow} from './settings.js';

function addHubConnection(page, window, executable, actions) {
    const group = new Adw.PreferencesGroup({title: '허브 연결'});
    const method = new Adw.ComboRow({title: '연결 방식', model: Gtk.StringList.new(['SSH', 'HTTPS'])});
    const address = new Adw.EntryRow({title: 'SSH 주소 (계정@호스트)'});
    const code = new Adw.PasswordEntryRow({title: '초대 코드', visible: false});
    const runner = new Adw.SwitchRow({title: '이 기기에서 예약 실행'});
    const row = new Adw.ActionRow({title: '허브에 연결'});
    const connect = new Gtk.Button({label: '연결', valign: Gtk.Align.CENTER, sensitive: false});
    row.add_suffix(connect);
    for (const item of [method, address, code, runner, row]) group.add(item);
    page.add(group);

    const addresses = ['', ''];
    let previous = 0;
    let busy = false;
    const update = () => {
        connect.sensitive = !busy && Boolean(address.text.trim()) && (!method.selected || Boolean(code.text.trim()));
    };
    method.connect('notify::selected', () => {
        addresses[previous] = address.text;
        previous = method.selected;
        address.title = previous ? 'HTTPS 주소' : 'SSH 주소 (계정@호스트)';
        address.text = addresses[previous];
        code.visible = Boolean(previous);
        runner.visible = !previous;
        update();
    });
    address.connect('changed', update);
    code.connect('changed', update);
    connect.connect('clicked', () => {
        busy = true;
        method.sensitive = address.sensitive = code.sensitive = runner.sensitive = false;
        row.subtitle = '허브 연결 확인 중';
        update();
        const input = JSON.stringify(method.selected
            ? {transport: 'https', address: address.text, code: code.text}
            : {transport: 'ssh', address: address.text, runner: runner.active});
        const finish = (error) => {
            busy = false;
            method.sensitive = address.sensitive = code.sensitive = runner.sensitive = true;
            if (error) row.subtitle = error;
            else {
                code.text = '';
                if (actions.get_action_enabled('reload')) {
                    actions.activate_action('reload', null);
                    row.subtitle = '연결됨 · 트레이 다시 시작 중';
                } else row.subtitle = '연결됨 · 트레이를 다시 시작하면 적용돼.';
            }
            update();
        };
        try {
            const flags = Gio.SubprocessFlags.STDIN_PIPE | Gio.SubprocessFlags.STDOUT_SILENCE | Gio.SubprocessFlags.STDERR_PIPE;
            const process = Gio.Subprocess.new([executable, 'hub-setup'], flags);
            process.communicate_utf8_async(input + '\n', null, (child, result) => {
                try {
                    const [, , error] = child.communicate_utf8_finish(result);
                    finish(child.get_successful() ? null : (error?.trim() || '허브에 연결할 수 없어.'));
                } catch (_) { finish('허브에 연결할 수 없어.'); }
            });
        } catch (_) { finish('허브 연결 프로그램을 실행할 수 없어.'); }
    });
}

export default class Preferences extends ExtensionPreferences {
    fillPreferencesWindow(window) {
        window.title = '트레이 설정';
        const settings = this.getSettings();
        const page = new Adw.PreferencesPage();
        const group = new Adw.PreferencesGroup({title: '표시'});
        page.add(group);
        window.add(page);
        const handlers = [];
        for (const [key, title, options] of [
            ['panel-position', '패널 위치', {left: '왼쪽 위', right: '오른쪽 위'}],
            ['panel-style', '표시 방식', panelStyles],
            ['layout', '상세 메뉴 모양', detailStyles],
        ]) {
            const keys = Object.keys(options);
            const row = new Adw.ComboRow({
                title, model: Gtk.StringList.new(Object.values(options)),
                selected: keys.indexOf(settings.get_string(key)),
            });
            group.add(row);
            row.connect('notify::selected', () => {
                const value = keys[row.selected];
                if (value && settings.get_string(key) !== value) settings.set_string(key, value);
            });
            handlers.push(settings.connect('changed::' + key, () => {
                row.selected = keys.indexOf(settings.get_string(key));
            }));
        }
        addEventSource(page, window);
        const actions = Gio.DBusActionGroup.get(Gio.DBus.session, 'org.gnome.Shell', actionPath);
        addHubConnection(page, window, this.dir.get_child('ai-usage-tray').get_path(), actions);
        const schedules = new Adw.PreferencesGroup({title: '예약 창'});
        page.add(schedules);
        const rows = new Map();
        for (const service of ['Claude', 'Codex']) {
            const row = new Adw.ActionRow({title: service + ' 예약', activatable: true, use_markup: false});
            row.add_suffix(new Gtk.Image({icon_name: 'window-new-symbolic'}));
            row.connect('activated', () => {
                try {
                    openScheduleWindow(this.dir, service, window.get_display().get_app_launch_context());
                } catch (e) {
                    window.add_toast(new Adw.Toast({title: service + ' 예약 창을 열 수 없어.'}));
                    console.error(e);
                }
            });
            schedules.add(row);
            rows.set(service.toLowerCase(), row);
        }
        const weeklyWake = new Adw.SwitchRow({title: 'Codex 주간 초기화 시 자동 깨우기',
            subtitle: '7일 사용률이 0%로 돌아오면 모델을 한 번 호출해.'});
        settings.bind('codex-weekly-wake', weeklyWake, 'active', Gio.SettingsBindFlags.DEFAULT);
        schedules.add(weeklyWake);
        const updates = new Adw.PreferencesGroup();
        page.add(updates);
        const automatic = new Adw.SwitchRow({title: '자동 업데이트',
            subtitle: '30분마다 새 버전을 확인하고 설치해.'});
        settings.bind('auto-update', automatic, 'active', Gio.SettingsBindFlags.DEFAULT);
        updates.add(automatic);
        const buttons = [['update', '프로그램 업데이트', 'software-update-available-symbolic'],
            ['reload', '트레이 다시 시작', 'view-refresh-symbolic']];
        for (const [key, title, icon_name] of buttons) {
            const row = new Adw.ActionRow({title, activatable: true, use_markup: false});
            row.add_suffix(new Gtk.Image({icon_name}));
            row.connect('activated', () => actions.activate_action(key, null));
            updates.add(row);
            rows.set(key, row);
        }
        const sync = () => {
            for (const [key, row] of rows) {
                const state = actions.get_action_state(key);
                // A panel loaded before this button existed still exports its other actions.
                row.subtitle = state?.deepUnpack() ?? (key === 'reload' && actions.has_action('update')
                    ? '한 번 다시 로그인한 뒤 사용할 수 있어.' : '패널 실행 대기');
                if (buttons.some(([name]) => name === key))
                    row.sensitive = actions.get_action_enabled(key);
            }
        };
        const signals = ['action-added', 'action-removed', 'action-state-changed', 'action-enabled-changed']
            .map(signal => actions.connect_after(signal, sync));
        sync();
        window.connect('close-request', () => {
            for (const id of handlers) settings.disconnect(id);
            for (const id of signals) actions.disconnect(id);
            return false;
        });
    }
}
