<script setup lang="ts">
import { computed, unref, ref } from "vue";
import { useI18n } from "vue-i18n";
import { RouterLink, RouterView, useRoute } from "vue-router";
import { storeToRefs } from "pinia";
import { APP_NAV_ITEMS, isNavItemActive } from "@/config/app-nav";
import TySerialPortIcon from "@/components/icons/TySerialPortIcon.vue";
import TyPortActivityIndicator from "@/components/TyPortActivityIndicator.vue";
import { useFeaturePortIndicators } from "@/features/serial-port-indicators/useFeaturePortIndicators";
import { useSettingsStore } from "@/stores/settings";
import { APP_VERSION } from "@/config/app";
import TyProjectSwitcher from "./TyProjectSwitcher.vue";
import appLogo from "../../brand/tyutool-data-write-icon.svg";

const route = useRoute();
const mainRef = ref<HTMLElement | null>(null);
const { t } = useI18n();

const fullBleedMain = computed(() => route.meta.layout === "fullBleed");
const fullBleedScrollMain = computed(
  () => route.meta.layout === "fullBleedScroll",
);
const hideChrome = computed(() => route.meta.chrome === "none");

const nav = computed(() =>
  APP_NAV_ITEMS.map((item) => ({
    ...item,
    label: t(item.labelKey),
  })),
);
const portIndicators = useFeaturePortIndicators();
const indicatorPaletteMode = computed(() => unref(portIndicators.paletteMode));
const indicatorActivePorts = computed(() => unref(portIndicators.activePorts));

const settings = useSettingsStore();
const { theme, locale } = storeToRefs(settings);

const themeIcon = computed(() => {
  if (theme.value === "light") return "sun";
  if (theme.value === "dark") return "moon";
  return "circle-half-stroke";
});
const themeTitle = computed(() => {
  if (theme.value === "light") return t("app.quickThemeOnLight");
  if (theme.value === "dark") return t("app.quickThemeOnDark");
  return t("app.quickThemeOnSystem");
});

function cycleTheme() {
  if (theme.value === "light") settings.setTheme("dark");
  else if (theme.value === "dark") settings.setTheme("system");
  else settings.setTheme("light");
}

const langBadge = computed(() => {
  // The settings store resolves "auto" to a concrete locale before storing;
  // showing the active i18n locale is more honest than the preference.
  return locale.value === "en" ? "EN" : "中";
});
const langTitle = computed(() =>
  locale.value === "en" ? t("app.quickLangOnEn") : t("app.quickLangOnZh"),
);

function toggleLang() {
  settings.setLocale(locale.value === "en" ? "zh-CN" : "en");
}

function navIndicator(name: string) {
  if (name === "flash" || name === "serial-debug" || name === "toolbox") {
    return portIndicators.indicatorForFeature(name);
  }
  return null;
}
</script>

<template>
  <div
    class="app-shell flex h-dvh max-h-dvh min-w-0 flex-col overflow-hidden md:flex-row"
    :style="{ color: 'var(--ty-text)', backgroundColor: 'var(--ty-canvas)' }"
  >
    <a
      href="#app-main"
      class="skip-content"
      @click.prevent="mainRef?.focus()"
      >{{ t("app.skipToContent") }}</a
    >
    <aside
      v-if="!hideChrome"
      :class="{ 'workbench-sidebar-compact': fullBleedMain }"
      class="workbench-sidebar flex w-full min-w-0 shrink-0 flex-col border-[var(--ty-border)] md:h-full md:max-h-none md:border-b-0 md:border-r"
      :aria-label="t('app.mainNav')"
    >
      <div class="workbench-brand flex items-center gap-3 px-4 py-6">
        <img
          :src="appLogo"
          alt=""
          class="size-8 shrink-0 rounded-lg bg-white p-0.5"
        />
        <div class="min-w-0">
          <span class="text-xl font-semibold tracking-tight">tyutool</span>
          <p class="mt-0.5 text-[11px] text-[var(--ty-text-muted)]">
            {{ t("app.workbench") }}
          </p>
        </div>
      </div>
      <TyProjectSwitcher />
      <nav
        class="workbench-nav flex min-w-0 flex-row gap-1 px-2 md:flex-1 md:flex-col md:overflow-visible"
        role="navigation"
      >
        <RouterLink
          v-for="item in nav"
          :key="item.to"
          :to="item.to"
          class="workbench-nav-item flex min-h-11 min-w-0 flex-1 cursor-pointer items-center justify-center gap-2 rounded-md px-2.5 py-2 text-[13px] font-medium transition-colors md:flex-none md:justify-start"
          :aria-current="isNavItemActive(route.path, item) ? 'page' : undefined"
        >
          <TySerialPortIcon
            v-if="item.customIcon === 'serial-port'"
            class="size-4 shrink-0"
          />
          <FontAwesomeIcon
            v-else
            :icon="item.faIcon!"
            class="size-4 shrink-0"
            aria-hidden="true"
          />
          <div class="flex min-w-0 items-center gap-1.5">
            <span
              class="min-w-0 truncate md:whitespace-normal md:overflow-visible md:leading-tight"
              >{{ item.label }}</span
            >
            <TyPortActivityIndicator
              v-if="navIndicator(item.name)"
              :indicator="navIndicator(item.name)!"
              :active-ports="indicatorActivePorts"
              :palette-mode="indicatorPaletteMode"
              :feature="item.name"
              surface="sidebar-nav"
            />
          </div>
        </RouterLink>
      </nav>

      <!-- Quick theme + language toggles (md+ only; mobile users go to /settings) -->
      <div
        class="hidden items-center justify-center gap-1 border-t border-[var(--ty-border)] px-2 py-3 md:flex"
      >
        <div class="flex shrink-0 items-center justify-center gap-0.5">
          <button
            type="button"
            class="flex size-9 items-center justify-center rounded-lg text-[var(--ty-text-muted)] transition-colors hover:bg-[var(--ty-surface-muted)] hover:text-[var(--ty-text)]"
            :title="themeTitle"
            :aria-label="themeTitle"
            @click="cycleTheme"
          >
            <FontAwesomeIcon
              :icon="['fas', themeIcon]"
              class="size-4"
              aria-hidden="true"
            />
          </button>
          <button
            type="button"
            class="flex h-9 min-w-9 items-center justify-center rounded-lg px-2 text-xs font-bold text-[var(--ty-text-muted)] transition-colors hover:bg-[var(--ty-surface-muted)] hover:text-[var(--ty-text)]"
            :title="langTitle"
            :aria-label="langTitle"
            @click="toggleLang"
          >
            {{ langBadge }}
          </button>
        </div>
        <span
          class="shrink-0 whitespace-nowrap font-mono text-[11px] text-[var(--ty-text-muted)]"
          >{{ APP_VERSION }}</span
        >
      </div>
    </aside>
    <div
      class="workbench-content flex min-h-0 min-w-0 flex-1 flex-col"
      :class="{ 'workbench-content-full-height': fullBleedMain }"
    >
      <main
        ref="mainRef"
        id="app-main"
        class="main-scroll min-h-0 min-w-0 flex-1 overflow-x-hidden"
        :class="
          fullBleedMain
            ? 'main-full-height flex flex-col p-2 md:p-0 max-lg:overflow-y-auto lg:overflow-hidden'
            : fullBleedScrollMain
              ? 'overflow-y-auto px-3 py-2 sm:px-4 sm:py-3 md:px-6 md:py-5'
              : 'overflow-y-auto px-4 py-5 sm:px-6 sm:py-6 md:px-6 md:py-5'
        "
        role="main"
        tabindex="-1"
      >
        <div
          class="w-full min-w-0"
          :class="
            fullBleedMain
              ? 'flex min-h-0 flex-1 flex-col'
              : fullBleedScrollMain
                ? ''
                : 'mx-auto max-w-5xl'
          "
        >
          <div
            class="min-w-0"
            :class="fullBleedMain ? 'flex min-h-0 w-full flex-1 flex-col' : ''"
          >
            <RouterView v-slot="{ Component }">
              <transition name="ty-route" mode="out-in">
                <keep-alive :include="['SerialDebugPage']">
                  <component :is="Component" :key="route.name" />
                </keep-alive>
              </transition>
            </RouterView>
          </div>
        </div>
      </main>
    </div>
  </div>
</template>

<style scoped>
.skip-content {
  position: fixed;
  top: 0.5rem;
  left: 0.5rem;
  z-index: 10060;
  padding: 0.5rem 1rem;
  border-radius: 0.5rem;
  background: var(--ty-surface);
  color: var(--ty-text);
  transform: translateY(-150%);
}
.skip-content:focus {
  transform: translateY(0);
}
.workbench-sidebar {
  background: var(--ty-sidebar);
}
.workbench-nav-item {
  color: var(--ty-text-muted);
}
.workbench-nav-item:hover {
  color: var(--ty-text);
  background: var(--ty-surface-muted);
}
.workbench-nav-item[aria-current="page"] {
  color: var(--ty-primary);
  background: var(--ty-primary-soft);
}
@media (min-width: 768px) {
  .workbench-sidebar {
    width: 160px;
    height: calc(100% - 24px);
    max-height: calc(100% - 24px);
    margin: 12px 0 12px 12px;
    overflow: hidden;
    border: 1px solid var(--ty-border);
    border-radius: var(--ty-radius);
  }
  .workbench-content {
    margin: 12px 12px 12px 0;
  }
  .workbench-sidebar-compact {
    height: calc(100% - 16px);
    max-height: calc(100% - 16px);
    margin: 8px 0 8px 8px;
  }
  .workbench-content-full-height {
    margin: 8px;
  }
}
@media (min-width: 768px) and (max-height: 720px) {
  .workbench-content:not(.workbench-content-full-height) {
    margin-block: 0;
  }
}
@media (min-width: 768px) and (max-width: 1100px) {
  .workbench-sidebar {
    width: 144px;
  }
  .workbench-brand {
    padding-inline: 12px;
    gap: 8px;
  }
}
.main-scroll:not(.main-full-height) {
  scrollbar-gutter: stable;
}
</style>
