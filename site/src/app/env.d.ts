/// <reference types="vite/client" />
/// <reference types="vaporpress/image" />
/// <reference types="@hebilicious/cssforge-unplugin/client" />

declare module "*.vue" {
  import type { VaporComponent } from "vue";
  const component: VaporComponent;
  export default component;
}
