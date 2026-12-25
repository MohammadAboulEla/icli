# خطة تطوير icli

## ملخص القرارات

| البند | القرار | المرحلة |
| --- | --- | --- |
| توحيد الدوال المساعدة في `ui.rs` | موافق | المرحلة 1 |
| تبسيط بناء `VideoFileResult` | موافق | المرحلة 1 |
| التعامل مع Ctrl+C | موافق | المرحلة 2 |
| حل الـ race في `unique_destination` | حل مقترح | المرحلة 2 |
| كشف التاجز بـ `ffprobe` | موافق | المرحلة 2 |
| ترميز بكارت الشاشة والكوديكات (`h264`/`hevc`/`av1`) | موافق | المرحلة 3 |
| ملف الإعدادات + أمر `config` | موافق مع إضافة | المرحلة 4 |
| خيار `--json` | موافق | المرحلة 5 |
| أمر `dedupe` | موافق | المرحلة 6 |
| تصغير الصور و mtime | مؤجل | لاحقاً |
| دعم HEIC وAVIF | مؤجل | لاحقاً |
| اختبارات التكامل (`assert_cmd`) | مؤجل | لاحقاً |
| شريط تقدم الفيديو، والإكمال التلقائي، وقائمة Explorer، والـ CI | متجاهل | — |

> [!NOTE]
> اقتراح أمر `purge` (مسح الأرشيف القديم) ماكانش عليه رد، فمش داخل الخطة لحد ما تقرر.

---

## المرحلة 1: إعادة تنظيم الكود (الأساس)

الهدف إن المراحل الجاية تشتغل على كود أنضف، فلازم تتعمل الأول.

### 1.1 موديول `src/ui.rs`
- **إنشاء** ملف `src/ui.rs` وتسجيله في `lib.rs`.
- **نقل** الدوال `format_bytes` و`file_name` و`print_savings` إليه، ودول دلوقتي متكررين في:
  - ملف `commands/clean.rs` (`format_bytes`)
  - ملف `commands/convert.rs` (الثلاثة)
  - ملف `commands/video.rs` (الثلاثة)
- **توحيد** `print_failed_files` كدالة عامة بتاخد iterator من `(path, message)`.
- **التحقق:** الأمر `cargo test` يعدّي، والمخرجات النصية تفضل زي ما هي بالظبط.

### 1.2 تبسيط `compress_one` في `core/video.rs`
- **إضافة** constructors:
  ```rust
  impl VideoFileResult {
      // Build a failed result with no output bytes
      fn failed(source: &Path, target: Option<PathBuf>, msg: impl Into<String>, source_bytes: u64) -> Self;
      // Build a skipped result
      fn skipped(source: &Path, target: Option<PathBuf>, msg: impl Into<String>, source_bytes: u64) -> Self;
  }
  ```
- **تقسيم** `compress_one` لدالة داخلية `try_compress(...) -> Result<VideoFileResult, String>` تستخدم `?`، والدالة الخارجية تحوّل الـ `Err` لـ `failed(...)` وتمسح الملف المؤقت في مكان واحد.
- **التحقق:** الأمر `cargo test` (اختبارات `video.rs` الموجودة بتغطي المسارات دي).

---

## المرحلة 2: الأمان والدقة

### 2.1 التعامل مع Ctrl+C
- **إضافة** مكتبة `ctrlc` وموديول `src/core/cancel.rs` فيه:
  - علم عام `static CANCELLED: AtomicBool`.
  - سجل للملفات المؤقتة النشطة `Mutex<HashSet<PathBuf>>` مع guard (RAII) يسجّل الملف عند الإنشاء ويشيله عند النجاح.
- **تعديل** تشغيل `ffmpeg`: بدل `.output()` نستخدم `.spawn()`، ونقرا الـ stderr في thread منفصل (عشان مايحصلش deadlock)، ونعمل loop بـ `try_wait()` يفحص `CANCELLED`، ولو اتلغى نعمل `kill()` ونمسح الملف المؤقت.
- **تعديل** الـ batch في الصور والفيديو: قبل كل ملف نفحص `CANCELLED` ونعلّم الباقي كـ "Cancelled".
- **عند الإلغاء:** نطبع ملخص جزئي (اللي خلص + اللي اتلغى) ونخرج بكود `130`.
- **تشمل** الملفات المؤقتة: `.<name>.icli_tmp_<pid>_<seq>.mp4` في الفيديو، والملف المؤقت في `write_atomic` للصور، و`.icli_tmp_*` في `renamer.rs`.
- **التحقق:** اختبار unit للـ guard، وتجربة يدوية بضغط Ctrl+C أثناء ضغط فيديو طويل والتأكد إن مفيش ملفات `icli_tmp` فاضلة.

### 2.2 حل الـ race في `unique_destination` (الحل المقترح)

**المشكلة:** الدالة بتفحص `exists()` وبعدين تعمل `fs::rename`. على ويندوز `fs::rename` **بيستبدل** الملف الموجود، فلو عمليتين اختاروا نفس الاسم في نفس اللحظة، واحدة هتمسح التانية من غير ما تحس.

**الحل:** نخلي النقل نفسه هو اللي يرفض الاستبدال بشكل atomic، ونعيد المحاولة بالاسم اللي بعده:
- **على ويندوز:** نستخدم `MoveFileExW` **من غير** `MOVEFILE_REPLACE_EXISTING`، فبيفشل بـ `ERROR_ALREADY_EXISTS` لو الاسم اتاخد (محتاج إضافة feature `Win32_Storage_FileSystem` لمكتبة `windows` الموجودة أصلاً).
- **على باقي الأنظمة:** نعمل `fs::hard_link(src, dest)` (بيفشل atomic لو الملف موجود) وبعدين `fs::remove_file(src)`، ولو الـ hard link مش مدعوم نرجع لـ `rename`.

```rust
// Move without overwriting; retry with the next numbered name on collision
pub fn move_no_replace(src: &Path, dest_dir: &Path, file_name: &str) -> Result<PathBuf> {
    for index in 0.. {
        let candidate = numbered_name(dest_dir, file_name, index);
        match platform_move_no_replace(src, &candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    unreachable!()
}
```

- **التحقق:** الاختبارات الحالية في `safe_delete.rs`، واختبار جديد ينقل ملفين بنفس الاسم بالتوازي (rayon) ويتأكد إن الاتنين موجودين في الأرشيف.

### 2.3 كشف التاجز بـ `ffprobe`
- **إضافة** دالة `probe_icli_tags(path) -> Option<IcliVideoTags>` تشغّل:
  ```text
  ffprobe -v error -show_entries format_tags=icli_compressed,icli_muted -of json <file>
  ```
  وتقرا النتيجة بـ `serde_json` (موجودة أصلاً).
- **الترتيب:** نجرب `ffprobe` الأول، ولو مش موجود أو فشل نرجع للبحث في البايتات الحالي (`read_icli_tags`).
- **الأداء:** نفحص وجود `ffprobe` مرة واحدة بس (`OnceLock<bool>`) بدل ما نحاول مع كل ملف.
- **التحقق:** الاختبار الحالي `reads_icli_metadata_tags_and_skips_in_directory_unless_forced` لازم يفضل شغال بالـ fallback، واختبار يدوي على ملف حقيقي اتضغط بـ icli.

---

## المرحلة 3: ترميز الفيديو بكارت الشاشة والكوديكات (H.265 / H.264 / AV1)

- **الخيارات الجديدة في `icli video`:**
  - خيار `--codec`: يدعم `hevc` (الافتراضي) و`h264` و`av1`.
  - خيار `--hw`: يدعم `auto` (الافتراضي) و`nvenc` و`cpu`.
- **آلية الاكتشاف التلقائي (`auto`):** نفحص مخرجات `ffmpeg -encoders` مرة واحدة (`OnceLock`) للتأكد من وجود `hevc_nvenc` / `h264_nvenc` / `av1_nvenc`. لو الكارت مش متاح، أو الكوديك مش مدعوم على الكارت (زي `av1_nvenc` على RTX 3070 Ti)، ننزل تلقائي لمُرمِّز المعالج المناسب بدون خطأ.
- **إعدادات `hevc_nvenc` المقترحة:**
  ```text
  -rc vbr -cq <val> -b:v 0 -preset p4..p7 -tune hq -spatial-aq 1 -temporal-aq 1 -rc-lookahead 32 -pix_fmt yuv420p -tag:v hvc1
  ```
- **جدول البروفايلات لكل كوديك:**

| البروفايل | ترميز `hevc_nvenc` (CQ / Preset / Audio) | ترميز `libx265` (CRF / Preset / Audio) | ترميز `libx264` (CRF / Preset / Audio) | ترميز `libsvtav1` (CRF / Preset / Audio) |
| --- | --- | --- | --- | --- |
| بروفايل `tiny` | `32` / `p7` / `64k` | `28` / `slow` / `64k` | `28` / `veryslow` / `64k` | `35` / `6` / `64k` |
| بروفايل `small` | `30` / `p6` / `96k` | `26` / `medium` / `96k` | `28` / `slow` / `96k` | `32` / `7` / `96k` |
| بروفايل `fast` | `28` / `p4` / `96k` | `26` / `fast` / `96k` | `26` / `fast` / `96k` | `30` / `8` / `96k` |
| بروفايل `balanced` | `26` / `p6` / `128k` | `23` / `medium` / `128k` | `23` / `medium` / `128k` | `28` / `6` / `128k` |
| بروفايل `high` | `21` / `p7` / `160k` | `19` / `slow` / `160k` | `19` / `slow` / `160k` | `24` / `5` / `160k` |

- **ملاحظة التوافق:** عند الحاجة لتوافق كامل مع Discord أو واتساب أو الأجهزة القديمة، استخدم `--codec h264`.
- **التحقق:** اختبارات unit لبناء أوامر `ffmpeg` لكل توليفة كوديك و`hw`، مع تجربة `--dry-run` وتجربة فعلية على كارت RTX 3070 Ti.

---

## المرحلة 4: ملف الإعدادات وأمر `config`

### 4.1 الملف
- **المكان:** `%APPDATA%\icli\config.toml` (وعلى باقي الأنظمة `~/.config/icli/config.toml`).
- **المكتبات الجديدة:** `serde` (derive) و`toml`.
- **الأولوية:** خيار سطر الأوامر ← بعدين ملف الإعدادات ← بعدين القيمة الافتراضية المدمجة.
- **مثال:**
  ```toml
  [img]
  format = "webp"
  quality = 90
  jobs = 4

  [webp]
  quality = 90

  [video]
  profile = "small"
  jobs = 1
  suffix = "_compressed"

  [rename]
  random_length = 8
  ```

### 4.2 المفاتيح المدعومة (المبدئية)

| المفتاح | النوع | الافتراضي الحالي |
| --- | --- | --- |
| مفتاح `img.format` | `webp`/`jpg`/`png` | `webp` |
| مفتاح `img.quality` | 1-100 | حسب الصيغة |
| مفتاح `img.jobs` | عدد | كل الأنوية |
| مفتاح `webp.quality` | 1-100 | 90 |
| مفتاح `video.profile` | `tiny`..`high` | `tiny` |
| مفتاح `video.codec` | `hevc`/`h264`/`av1` | `hevc` |
| مفتاح `video.hw` | `auto`/`nvenc`/`cpu` | `auto` |
| مفتاح `video.crf` | 0-51 | حسب البروفايل |
| مفتاح `video.preset` | اسم preset | حسب البروفايل |
| مفتاح `video.audio_bitrate` | زي `96k` | حسب البروفايل |
| مفتاح `video.suffix` | نص | `_compressed` |
| مفتاح `video.jobs` | عدد | 1 |
| مفتاح `rename.random_length` | عدد | القيمة الحالية |
| مفتاح `general.stats` | `true`/`false` | `false` |

### 4.3 أمر `icli config` (الإضافة اللي طلبتها)
```powershell
icli config list                      # Show all keys with effective value and source (default/config)
icli config get video.profile         # Print one value
icli config set video.profile small   # Validate and save a value
icli config unset video.profile       # Remove a key (fall back to built-in default)
icli config reset                     # Delete all user settings (asks for confirmation)
icli config path                      # Print the config file location
icli config edit                      # Open the file in the default editor (notepad on Windows)
```
- **التحقق من القيم:** أمر `set` يرفض أي مفتاح مش معروف أو قيمة غلط (بإعادة استخدام `ValueEnum` و`VALID_FFMPEG_PRESETS` و`resolve_spec`).
- **التعديل المطلوب في الـ args:** الخيارات اللي ليها `default_value` (زي `--format` و`--profile` و`--jobs`) لازم تتحول لـ `Option<T>` عشان نعرف المستخدم كتبها ولا لأ، وبعدين ندمجها مع الإعدادات في مكان واحد.
- **ملف `config edit`:** بعد ما المحرر يتقفل، نعمل validate للملف ونطبع أي أخطاء.
- **التحقق:** اختبارات unit للقراءة والكتابة والدمج والأولوية (بمسار config مؤقت عن طريق متغير بيئة `ICLI_CONFIG`)، وتحديث `help.rs` و`README.md`.

---

## المرحلة 5: خيار `--json`
- **خيار عام** `--json` على مستوى `Cli` (يتطبق على كل الأوامر).
- **إضافة** `#[derive(Serialize)]` على structs النتايج (`BatchConversionResult` و`BatchVideoResult` و`CleanBatch` و`RenameBatchResult` و`RestoreOp`...).
- **في وضع JSON:** نقفل شريط التقدم والألوان، ونطبع object واحد في الآخر على stdout، والأخطاء تطلع كـ `{"error": "..."}` على stderr مع نفس كود الخروج.
- **شكل المخرجات:**
  ```json
  {
    "command": "img",
    "dry_run": false,
    "converted": 12, "skipped": 3, "failed": 1,
    "source_bytes": 52428800, "target_bytes": 10485760,
    "files": [{ "source": "a.png", "target": "a.webp", "status": "converted", "message": "" }]
  }
  ```
- **التحقق:** اختبار unit لكل نوع نتيجة إنه بيتحول JSON صح، وتجربة `icli img -a --dry-run --json | ConvertFrom-Json`.

---

## المرحلة 6: أمر `dedupe`
```powershell
icli dedupe --dry-run                       # Preview duplicate images in current folder
icli dedupe -d ./photos -r -t all --stats   # Archive duplicates recursively
icli dedupe --keep newest                   # Keep the newest copy of each group
```
- **الخطوات:**
  1. **تجميع** الملفات حسب الحجم (الملفات اللي حجمها فريد بتتشال فوراً).
  2. **حساب** hash جزئي (أول 64KB) للمجموعات المتبقية.
  3. **حساب** hash كامل بـ `blake3` (مكتبة جديدة) للي لسه متشابهين، وبالتوازي بـ `rayon`.
- **اختيار النسخة اللي تفضل** بخيار `--keep`: `oldest` (الافتراضي) أو `newest` أو `shortest-name`.
- **النسخ المكررة** تتنقل للأرشيف بـ `move_to_safe_delete` (بالحل الجديد من 2.2)، فتقدر ترجعها بـ `icli restore`.
- **تجاهل** فولدر `icli_archive` أثناء الفحص.
- **دعم** `--dry-run` و`--stats` و`--json`.
- **التحقق:** اختبارات unit لملفات متطابقة، وملفات بنفس الحجم ومحتوى مختلف، وفولدرات متداخلة، وقواعد `--keep`.

---

## مؤجل
- **تصغير الصور:** خيارات `--max-width` / `--max-height` / `--strip-metadata` والحفاظ على mtime.
- **دعم HEIC وAVIF.**
- **اختبارات التكامل** بـ `assert_cmd`.

## ترتيب التنفيذ والتحقق
1. **المرحلة 1**، وبعدها `cargo test` و`cargo clippy`، وبعدين `git commit`.
2. **المرحلة 2**، وبعدها `cargo test` وتجربة Ctrl+C يدوياً، وبعدين `git commit`.
3. **المرحلة 3**، وبعدها `cargo test` وتجربة `--dry-run` وفيديو حقيقي على الكارت، وبعدين `git commit`.
4. **المرحلة 4**، وبعدها `cargo test` وتحديث `README.md` و`help.rs`، وبعدين `git commit`.
5. **المرحلة 5**، وبعدها `cargo test`، وبعدين `git commit`.
6. **المرحلة 6**، وبعدها `cargo test` و`cargo build --release`، وبعدين `git commit`.
