import { defineConfig } from "@hebilicious/cssforge";

export default defineConfig({
  typography: {
    fluid: {
      text: {
        value: {
          minWidth: 360,
          minFontSize: 15,
          minTypeScale: 1.125,
          maxWidth: 1440,
          maxFontSize: 16,
          maxTypeScale: 1.18,
          positiveSteps: 3,
          negativeSteps: 2,
        },
      },
      display: {
        value: {
          minWidth: 360,
          minFontSize: 20,
          minTypeScale: 1.2,
          maxWidth: 1440,
          maxFontSize: 22,
          maxTypeScale: 1.36,
          positiveSteps: 5,
          negativeSteps: 1,
        },
      },
    },
    weight: {
      display: { value: { regular: "400", medium: "500", bold: "700" } },
    },
  },
  spacing: {
    fluid: {
      space: {
        value: {
          minSize: 14,
          maxSize: 18,
          minWidth: 360,
          maxWidth: 1440,
          negativeSteps: [0.25, 0.5, 0.75],
          positiveSteps: [1.5, 2, 3, 4, 6, 8],
        },
      },
    },
  },
  primitives: {
    font: {
      value: {
        family: {
          value: {
            display: '"Monaspace Xenon", monospace',
            sans: '"Monaspace Argon", monospace',
            label: '"Monaspace Krypton", monospace',
            mono: '"Monaspace Neon", monospace',
          },
        },
        tracking: {
          value: { tight: "-0.025em", normal: "0", label: "0.18em", wide: "0.24em" },
        },
      },
    },
    radius: {
      value: {
        size: { value: { s: "6px", m: "10px", l: "16px", xl: "22px" } },
      },
    },
    layout: {
      value: {
        width: { value: { content: "1200px", wide: "1320px" } },
        gutter: { value: { inline: "clamp(1rem, 4vw, 2.5rem)" } },
      },
    },
  },
  colors: {
    palette: {
      value: {
        ink: {
          value: {
            950: { hex: "#05080d" },
            925: { hex: "#070a10" },
            900: { hex: "#090d14" },
            800: { hex: "#0f1622" },
            700: { hex: "#162030" },
            600: { hex: "#233044" },
          },
        },
        copper: {
          value: {
            300: { hex: "#ff9a73" },
            400: { hex: "#ef6937" },
            500: { hex: "#e85d2a" },
            700: { hex: "#9c3917" },
            900: { hex: "#3d1609" },
          },
        },
        brass: {
          value: {
            200: { hex: "#f4e1a8" },
            300: { hex: "#e5c470" },
            400: { hex: "#d4a64a" },
            600: { hex: "#9b762e" },
            800: { hex: "#4c3916" },
            950: { hex: "#231a0a" },
          },
        },
        radar: {
          value: {
            200: { hex: "#b8ffe2" },
            400: { hex: "#2ef2a2" },
            600: { hex: "#18b878" },
            900: { hex: "#0c3b29" },
          },
        },
        cyan: {
          value: {
            300: { hex: "#8df1ff" },
            400: { hex: "#38e8ff" },
            700: { hex: "#146e82" },
          },
        },
        slate: {
          value: {
            100: { hex: "#eef3f8" },
            300: { hex: "#c7d3e0" },
            400: { hex: "#9fb0c4" },
            500: { hex: "#7c8fa6" },
          },
        },
      },
    },
  },
});
