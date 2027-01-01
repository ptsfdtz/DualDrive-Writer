// The site makes no cross-origin requests. Keep the library and its license together.
import { copyFileSync, mkdirSync } from 'node:fs';
mkdirSync('_site/vendor', { recursive: true });
for (const f of ['index.html', 'style.css', 'app.js', 'viewer.js', 'motion.js',
  'path.js', 'geometry.js', 'writer.bin', 'fallback.js']) {
  copyFileSync(f, '_site/' + f);
}
const three = 'node_modules/three/';
for (const f of ['build/three.module.js', 'build/three.core.js',
  'examples/jsm/controls/OrbitControls.js', 'LICENSE']) {
  copyFileSync(three + f, '_site/vendor/' + f.split('/').pop());
}
