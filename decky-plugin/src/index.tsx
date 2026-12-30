import { useEffect, useState, useCallback } from "react";
import { callable, definePlugin, openFilePicker } from "@decky/api";
import {
  ButtonItem,
  ConfirmModal,
  DropdownItem,
  Field,
  PanelSection,
  PanelSectionRow,
  Navigation,
  ToggleField,
  showModal,
} from "@decky/ui";
import { FaLanguage } from "react-icons/fa";

interface PackMeta {
  slug: string;
  name: string;
  pairs: number;
  regex_count: number;
  bytes: number;
}

interface DownloadItem {
  name: string;
  path: string;
  size_kb: number;
  is_dir: boolean;
}

interface StatusResponse {
  version: string;
  patch: {
    os: string;
    game_found: boolean;
    game_dir: string;
    agent_installed: boolean;
    dict_deployed: boolean;
    launch_options_ok: boolean;
  };
  active_pack: string;
  auto_master?: boolean;
  packs: PackMeta[];
  fit: boolean;
  font_fix: boolean;
  marquee: boolean;
  original: boolean;
  touch_mode: boolean;
  gamepad_mode: boolean;
  show_orig: boolean;
  web_url: string;
  downloads: DownloadItem[];
  llm: {
    has_key: boolean;
    model: string;
    progress: {
      running: boolean;
      done: number;
      total: number;
      accepted: number;
      last_message: string;
    };
  };
}

interface ActionResult {
  ok?: boolean;
  message?: string;
  error?: string;
  available?: boolean;
  current?: string;
  latest?: string;
  checked?: number;
  issues?: { en: string; ru: string; reason: string }[];
}

const getStatus = callable<[], StatusResponse>("get_status");
const patchGame = callable<[], ActionResult>("patch_game");
const unpatchGame = callable<[], ActionResult>("unpatch_game");
const launchGame = callable<[], ActionResult>("launch_game");
const importArchive = callable<[path: string], ActionResult>("import_archive");
const selectPack = callable<[slug: string], ActionResult>("select_pack");
const rebuildPack = callable<[], ActionResult>("rebuild_pack");
const syncDict = callable<[merge: boolean], ActionResult>("sync_dict");
const syncDictUrl = callable<[url: string], ActionResult>("sync_dict_url");
const DICT_BASE = "https://github.com/davnozdu/mtga-ru-launcher/releases/download/dict-master/";
const DICTS = [
  { file: "dict-master.zip", label: "Мастер-словарь" },
  { file: "dict-claude.zip", label: "Словарь от Claude" },
  { file: "dict-gpt.zip", label: "Словарь от ChatGPT" },
  { file: "dict-gemini.zip", label: "Словарь от Gemini" },
];
// журнал открывается во встроенном браузере Steam поверх игры
const openJournal = (live: boolean) => Navigation.NavigateToExternalWeb(`http://127.0.0.1:8738/journal${live ? "?live=1" : ""}`);
const setFlags = callable<
  [fit: boolean, font_fix: boolean, marquee: boolean, original: boolean, touch_mode: boolean, gamepad_mode: boolean],
  ActionResult
>("set_flags");
const setShowOrig = callable<[enabled: boolean], ActionResult>("set_show_orig");
interface UiOptions {
  magnifier: "auto" | "on" | "off";
  hints: boolean;
  rumble: boolean;
}
const getUiOptions = callable<[], UiOptions>("get_ui_options");
const setUiOption = callable<[name: string, value: string | boolean], ActionResult>("set_ui_option");
const validatePack = callable<[], ActionResult>("validate_pack");
const llmStart = callable<[only_missing: boolean], ActionResult>("llm_start");
const llmStop = callable<[], ActionResult>("llm_stop");
const checkUpdate = callable<[], ActionResult>("check_update");
const getLog = callable<[], string>("get_log");

function Content() {
  const [st, setSt] = useState<StatusResponse | null>(null);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");
  const [ui, setUi] = useState<UiOptions | null>(null);

  useEffect(() => {
    getUiOptions().then(setUi).catch(() => setUi(null));
  }, []);

  const changeUi = async (name: keyof UiOptions, value: string | boolean) => {
    const res = await setUiOption(name, value);
    if (res.error) setNotice(`Ошибка: ${res.error}`);
    setUi(await getUiOptions());
  };

  const refresh = useCallback(async () => {
    try {
      const data = await getStatus();
      if (data && data.patch) setSt(data);
    } catch (e) {
      setNotice(`Ошибка: ${String(e)}`);
    }
  }, []);

  useEffect(() => {
    refresh();
    const id = setInterval(refresh, 3000);
    return () => clearInterval(id);
  }, [refresh]);

  const run = async (fn: () => Promise<ActionResult>, msg?: string) => {
    setBusy(true);
    if (msg) setNotice(msg);
    try {
      const res = await fn();
      if (res.error) setNotice(`Ошибка: ${res.error}`);
      else if (res.message) setNotice(res.message);
      else setNotice("Готово");
      await refresh();
    } catch (e) {
      setNotice(`Ошибка: ${String(e)}`);
    } finally {
      setBusy(false);
    }
  };

  const onCheckUpdate = async () => {
    setBusy(true);
    setNotice("Проверяю обновления...");
    try {
      const u = await checkUpdate();
      if (u.error) setNotice(`Ошибка: ${u.error}`);
      else if (u.available)
        setNotice(
          `Доступна новая версия v${u.latest} (текущая v${u.current}). Скачайте mtga-ru-steamos-decky.zip со страницы github.com/davnozdu/mtga-ru-desktop/releases/latest и установите: Decky → шестерёнка → Developer → Install Plugin from ZIP. Настройки и переводы сохранятся.`
        );
      else setNotice(`Установлена последняя версия v${u.current}`);
    } finally {
      setBusy(false);
    }
  };

  const onValidate = async () => {
    setBusy(true);
    setNotice("Проверяю перевод...");
    try {
      const r = await validatePack();
      setNotice(`Проверено: ${r.checked ?? 0}, замечаний: ${r.issues?.length ?? 0}`);
    } finally {
      setBusy(false);
    }
  };

  const setSteamLaunchOpt = (enable: boolean) => {
    try {
      const sc = (window as any).SteamClient;
      if (sc?.Apps?.SetAppLaunchOptions) {
        sc.Apps.SetAppLaunchOptions(
          2141910,
          enable ? 'WINEDLLOVERRIDES="winhttp=n,b" %command%' : ""
        );
      }
    } catch {
      // fallback already handled via localconfig.vdf in Rust backend
    }
  };

  const onPatchClick = async () => {
    setSteamLaunchOpt(true);
    await run(patchGame, "Патчинг игры и запись параметров запуска Steam...");
  };

  const onUnpatchClick = async () => {
    setSteamLaunchOpt(false);
    await run(unpatchGame, "Удаление патча...");
  };

  const onBrowseImport = async () => {
    try {
      // Derive user's home/Downloads from game_dir if available
      let startDir = "/home";
      if (st?.patch?.game_dir) {
        const m = st.patch.game_dir.match(/^(\/home\/[^/]+)/);
        if (m) startDir = `${m[1]}/Downloads`;
      }
      const res = await openFilePicker(
        0 as any, // FileSelectionType.FILE
        startDir,
        true,
        true,
        undefined,
        ["zip", "txt", "json", "bin"],
        false,
        true
      );
      const chosen = res?.realpath || res?.path;
      if (chosen) {
        await run(() => importArchive(chosen), `Импорт ${chosen.split("/").pop()}...`);
      }
    } catch (e) {
      // User cancelled picker or picker error
      const msg = String(e);
      if (!msg.toLowerCase().includes("cancel")) {
        setNotice(`Ошибка выбора файла: ${msg}`);
      }
    }
  };

  const openLog = async () => {
    const text = await getLog();
    showModal(
      <ConfirmModal
        strTitle="Лог mtga_ru.log"
        strDescription={
          <div style={{ fontSize: "11px", whiteSpace: "pre-wrap", maxHeight: "320px", overflowY: "auto", fontFamily: "monospace" }}>
            {text}
          </div>
        }
        strOKButtonText="Закрыть"
        bAlertDialog
      />
    );
  };

  if (!st) {
    return (
      <PanelSection title="MTGA RU Native">
        <PanelSectionRow><Field label="Запуск Rust-ядра..." /></PanelSectionRow>
      </PanelSection>
    );
  }

  const ready = st.patch.agent_installed && st.patch.launch_options_ok && st.patch.dict_deployed;
  const active = st.packs.find((p) => p.slug === st.active_pack);

  return (
    <>
      <PanelSection title={`MTGA RU v${st.version}`}>
        <PanelSectionRow>
          <Field
            label="Статус"
            description={
              !st.patch.game_found
                ? "MTG Arena не найдена"
                : ready
                ? `Готов · ${active ? `${active.name} (${active.pairs} пар)` : "dict.bin"}`
                : "Нажмите «Пропатчить игру»"
            }
          >
            <span style={{ color: ready ? "#4ade80" : "#facc15", fontWeight: 600 }}>
              {ready ? "Готов" : "Настройка"}
            </span>
          </Field>
        </PanelSectionRow>

        {notice && (
          <PanelSectionRow>
            <div style={{ fontSize: "12px", color: "#93c5fd", whiteSpace: "pre-wrap" }}>{notice}</div>
          </PanelSectionRow>
        )}

        <PanelSectionRow>
          <ButtonItem layout="below" disabled={busy || !st.patch.game_found} onClick={() => run(launchGame, "Запуск MTG Arena...")}>
            ▶ Запустить игру
          </ButtonItem>
        </PanelSectionRow>

        <PanelSectionRow>
          <ButtonItem layout="below" disabled={busy || !st.patch.game_found} onClick={onPatchClick}>
            ⚡ Пропатчить игру
          </ButtonItem>
        </PanelSectionRow>

        <PanelSectionRow>
          <ButtonItem layout="below" onClick={() => openJournal(true)} description="Карты, которые соперник уже показал в этом матче">
            ▣ Карты соперника
          </ButtonItem>
        </PanelSectionRow>

        <PanelSectionRow>
          <ButtonItem layout="below" onClick={() => openJournal(false)} description="Партии по ходам, закладки, колоды">
            📖 Журнал партий
          </ButtonItem>
        </PanelSectionRow>

        {ready && (
          <PanelSectionRow>
            <ToggleField
              label="Показать оригинал (EN)"
              description="Мгновенное переключение РУ ↔ EN в игре"
              checked={st.show_orig}
              disabled={busy}
              onChange={(v) => run(() => setShowOrig(v))}
            />
          </PanelSectionRow>
        )}
      </PanelSection>

      <PanelSection title="Переводы и архивы">
        {st.auto_master && (
          <PanelSectionRow>
            <Field label="Загружаю словари…" description="Идёт сама, один раз. Готовые появляются в списке, играть можно уже с первым" />
          </PanelSectionRow>
        )}
        {st.packs.map((p) => (
          <PanelSectionRow key={p.slug}>
            <ButtonItem
              layout="below"
              disabled={busy}
              description={`${p.pairs} пар · ${Math.round(p.bytes / 1024)} КБ`}
              onClick={() => run(() => selectPack(p.slug))}
            >
              {p.slug === st.active_pack ? `✓ ${p.name}` : p.name}
            </ButtonItem>
          </PanelSectionRow>
        ))}

        <PanelSectionRow>
          <ButtonItem layout="below" disabled={busy} onClick={() => run(() => syncDict(false), "Скачиваю словарь (GitHub / Сервер)...")}>
            ☁ Обновить словарь (GitHub / Сервер)
          </ButtonItem>
        </PanelSectionRow>

        {DICTS.map((d) => (
          <PanelSectionRow key={d.file}>
            <ButtonItem
              layout="below"
              disabled={busy}
              onClick={() => run(() => syncDictUrl(DICT_BASE + d.file), `Скачиваю: ${d.label}...`)}
            >
              ☁ Обновить: {d.label}
            </ButtonItem>
          </PanelSectionRow>
        ))}

        <PanelSectionRow>
          <ButtonItem layout="below" disabled={busy} onClick={() => run(rebuildPack, "Пересборка dict.bin...")}>
            ↻ Пересобрать перевод (dict.bin)
          </ButtonItem>
        </PanelSectionRow>

        <PanelSectionRow>
          <ButtonItem
            layout="below"
            disabled={busy}
            description="Выбрать .zip (BepInEx/XUnity), .txt, pack.json или dict.bin"
            onClick={onBrowseImport}
          >
            📂 Обзор — импорт архива
          </ButtonItem>
        </PanelSectionRow>

        <PanelSectionRow>
          <Field
            label="Загрузка с телефона / ПК по Wi-Fi"
            description={`Откройте в браузере: ${st.web_url}`}
          />
        </PanelSectionRow>
      </PanelSection>

      <PanelSection title="Нейросеть и проверка">
        {st.llm.progress.last_message && (
          <PanelSectionRow>
            <div style={{ fontSize: "11px", color: "#a7f3d0" }}>{st.llm.progress.last_message}</div>
          </PanelSectionRow>
        )}
        <PanelSectionRow>
          <ButtonItem
            layout="below"
            disabled={busy || st.llm.progress.running}
            description={st.llm.has_key ? `Модель: ${st.llm.model}` : `Укажите API-ключ в ${st.web_url}`}
            onClick={() => run(() => llmStart(true), "Запуск доперевода нейросетью...")}
          >
            ⇩ Доперевести новое (LLM)
          </ButtonItem>
        </PanelSectionRow>
        {st.llm.progress.running && (
          <PanelSectionRow>
            <ButtonItem layout="below" onClick={() => run(llmStop, "Остановка...")}>
              Остановить перевод
            </ButtonItem>
          </PanelSectionRow>
        )}
        <PanelSectionRow>
          <ButtonItem layout="below" disabled={busy} onClick={onValidate}>
            Проверить перевод
          </ButtonItem>
        </PanelSectionRow>
      </PanelSection>

      <PanelSection title="Настройки и обновления">
        <PanelSectionRow>
          <ToggleField
            label="Тач-режим (как iPad)"
            description="Скрыть курсор мыши, долгий тап = просмотр карты, без залипаний, тройной тап в левом верхнем углу = РУ↔EN"
            checked={st.touch_mode}
            disabled={busy}
            onChange={(v) => run(() => setFlags(st.fit, st.font_fix, st.marquee, st.original, v, st.gamepad_mode))}
          />
        </PanelSectionRow>
        <PanelSectionRow>
          <ToggleField
            label="Геймпад (ROG Ally / Steam Deck)"
            description="Л.стик и крестовина = золотая рамка (без курсора мыши!), A+Л.стик = перетаскивание, П.стик = скролл, A = клик/разыграть, X = карта, Y = Space, B = назад (2×B = Главная), LB = рука↔поле, RB = главная кнопка, LT/RT/L3/R3 = контроль/пас/Z, View = РУ↔EN (View+стик = курсор)"
            checked={st.gamepad_mode}
            disabled={busy}
            onChange={(v) => run(() => setFlags(st.fit, st.font_fix, st.marquee, st.original, st.touch_mode, v))}
          />
        </PanelSectionRow>
        {ui && (
          <>
            <PanelSectionRow>
              <DropdownItem
                label="Лупа для карт"
                description="Крупная карта по кнопке X. Авто: включена на экране приставки, выключена на телевизоре и в очках"
                rgOptions={[
                  { data: "auto", label: "Авто" },
                  { data: "on", label: "Включена" },
                  { data: "off", label: "Выключена" },
                ]}
                selectedOption={ui.magnifier}
                onChange={(o) => changeUi("magnifier", o.data)}
              />
            </PanelSectionRow>
            <PanelSectionRow>
              <ToggleField
                label="Подсказки кнопок"
                description="Плашка под рамкой (View+X)"
                checked={ui.hints}
                onChange={(v) => changeUi("hints", v)}
              />
            </PanelSectionRow>
            <PanelSectionRow>
              <ToggleField
                label="Вибрация"
                description="Толчок, когда игра ждёт вашего решения (View+LB)"
                checked={ui.rumble}
                onChange={(v) => changeUi("rumble", v)}
              />
            </PanelSectionRow>
          </>
        )}
        <PanelSectionRow>
          <ToggleField
            label="Фикс кириллицы (RU шрифт)"
            checked={st.font_fix}
            disabled={busy}
            onChange={(v) => run(() => setFlags(st.fit, v, st.marquee, st.original, st.touch_mode, st.gamepad_mode))}
          />
        </PanelSectionRow>
        <PanelSectionRow>
          <ToggleField
            label="Автоподгонка шрифта"
            checked={st.fit}
            disabled={busy}
            onChange={(v) => run(() => setFlags(v, st.font_fix, st.marquee, st.original, st.touch_mode, st.gamepad_mode))}
          />
        </PanelSectionRow>
        <PanelSectionRow>
          <ToggleField
            label="Листать длинный текст"
            checked={st.marquee}
            disabled={busy}
            onChange={(v) => run(() => setFlags(st.fit, st.font_fix, v, st.original, st.touch_mode, st.gamepad_mode))}
          />
        </PanelSectionRow>
        <PanelSectionRow>
          <ToggleField
            label="Переключатель «русский ↔ оригинал»"
            description="Включает живое переключение перевода без перезапуска игры"
            checked={st.original}
            disabled={busy}
            onChange={(v) => run(() => setFlags(st.fit, st.font_fix, st.marquee, v, st.touch_mode, st.gamepad_mode))}
          />
        </PanelSectionRow>
        <PanelSectionRow>
          <ButtonItem layout="below" disabled={busy} onClick={onCheckUpdate}>
            Проверить обновления
          </ButtonItem>
        </PanelSectionRow>
        <PanelSectionRow>
          <ButtonItem layout="below" onClick={openLog}>
            Показать лог (mtga_ru.log)
          </ButtonItem>
        </PanelSectionRow>
        {st.patch.agent_installed && (
          <PanelSectionRow>
            <ButtonItem layout="below" disabled={busy} onClick={onUnpatchClick}>
              Отключить и удалить патч
            </ButtonItem>
          </PanelSectionRow>
        )}
      </PanelSection>
    </>
  );
}

export default definePlugin(() => ({
  name: "MTGA RU Native",
  titleView: <div style={{ fontWeight: 700 }}>MTGA RU Native</div>,
  content: <Content />,
  icon: <FaLanguage />,
  onDismount() {},
}));
