export interface Face {
  readonly family: string;
  readonly weight: number;
}

export const routeFaces: Readonly<Record<"home" | "docs", readonly Face[]>> = {
  home: [
    { family: "Monaspace Xenon", weight: 700 },
    { family: "Monaspace Argon", weight: 400 },
    { family: "Monaspace Krypton", weight: 500 },
    { family: "Monaspace Neon", weight: 400 },
  ],
  docs: [
    { family: "Monaspace Xenon", weight: 700 },
    { family: "Monaspace Argon", weight: 400 },
    { family: "Monaspace Argon", weight: 500 },
    { family: "Monaspace Krypton", weight: 500 },
    { family: "Monaspace Neon", weight: 400 },
  ],
};
