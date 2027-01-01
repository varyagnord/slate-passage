use super::*;

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
pub struct AnnouncementStyle {
    pub emoji: bool,
    pub bold: bool,
    pub italic: bool,
    pub highlight: bool,
    pub quotes: bool,
    pub points: u8,
    pub marker: String,
    pub link: String,
}
impl AnnouncementStyle {
    pub fn defaults(max: bool) -> Self {
        Self {
            emoji: true,
            bold: true,
            italic: false,
            highlight: true,
            quotes: true,
            points: if max { 2 } else { 3 },
            marker: if max { "•" } else { "🔹" }.into(),
            link: "Читать на сайте →".into(),
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
#[serde(default)]
pub struct DispatchOptions {
    pub sample_minutes: u16,
    pub telegram_style: AnnouncementStyle,
    pub max_style: AnnouncementStyle,
    pub mail_tg: bool,
    pub mail_max: bool,
    pub mail_vk: bool,
    pub mail_dzen: String,
    pub blog_tg: bool,
    pub blog_max: bool,
    pub blog_vk: bool,
    pub blog_dzen: String,
    pub adapt: bool,
    pub report: bool,
    pub retry: bool,
    pub prompt: String,
    pub timeout: i32,
    pub retry_days: i32,
}
impl Default for DispatchOptions {
    fn default() -> Self {
        Self{sample_minutes:60,telegram_style:AnnouncementStyle::defaults(false), max_style:AnnouncementStyle::defaults(true),mail_tg:true,mail_max:true,mail_vk:true,mail_dzen:"publish".into(),
            blog_tg:true,blog_max:true,blog_vk:true,blog_dzen:"publish".into(),
            adapt:true,report:true,retry:true,retry_days:7,timeout:90,
            prompt:"Пиши для владельцев магазинов OpenCart. Начни с практической пользы или конкретного изменения. Для Telegram выдели действия, для MAX дай короткую суть, для VK объясни на примере из текста. Не повторяй заголовок, избегай канцелярита, кликбейта и неподтверждённых обещаний.".into()}
    }
}

impl DispatchOptions {
    pub fn mail_summary(&self, blog: bool) -> String {
        let (section,tg,max,vk,dzen) = if blog {
            ("блог",self.blog_tg,self.blog_max,self.blog_vk,&self.blog_dzen)
        } else {
            ("новости",self.mail_tg,self.mail_max,self.mail_vk,&self.mail_dzen)
        };
        let mut names = vec![section];
        if tg {
            names.push("Telegram")
        }
        if max {
            names.push("MAX")
        }
        if vk {
            names.push("VK")
        }
        match dzen.as_str() {
            "publish" => names.push("Дзен"),
            "draft" => names.push("черновик Дзена"),
            _ => {}
        }
        names.join(", ")
    }
}
#[derive(serde::Serialize, serde::Deserialize, Clone)]
#[serde(default)]
pub struct MailOptions {
    pub distribution: DispatchOptions,
    pub enabled: bool,
    pub automatic: bool,
    pub publish_copy: bool,
    pub copy_missing: String,
    pub web: bool,
    pub idle: bool,
    pub covers: bool,
    pub max_cover: bool,
    pub max_edit_minutes: i32,
    pub max_edit_steps: i32,
    pub max_publish: bool,
    pub max_enabled: bool,
    pub max_result: bool,
    pub show_subject: bool,
    pub notify: bool,
    pub host: String,
    pub senders: String,
    pub formats: String,
    pub interval: i32,
    pub days: i32,
    pub retention: i32,
    pub limit: i32,
    pub prompts: Vec<String>,
}
impl Default for MailOptions {
    fn default() -> Self {
        Self{distribution:DispatchOptions::default(),publish_copy:false,copy_missing:"generate".into(),max_edit_minutes:10,max_edit_steps:40,max_cover:true,max_publish:false,max_enabled:false,max_result:true,show_subject:false,web:false,enabled:false,automatic:true,idle:true,covers:true,notify:true,
 host:"mail.master83.ru".into(),senders:String::new(),formats:"docx pdf md txt".into(),interval:5,days:7,retention:30,limit:10,
 prompts:vec![
 "Определи формат по замыслу автора. Если текст уже готов, ограничься корректурой.",
 "Напиши практическую статью для владельца магазина OpenCart. Начни с задачи и покажи последовательность действий.",
 "Подготовь короткую новость. Что произошло, кого затронет и что проверить. Не добавляй дату от себя.",
 "Сопоставь варианты по одинаковым критериям. Где уместно, добавь таблицу и ограничения.",
 "Подготовь пошаговую инструкцию. Укажи предпосылки, порядок действий и проверку результата.",
 "Сохрани авторский голос, порядок, факты, цитаты, ссылки и числа. Исправь только опечатки, пунктуацию и форматирование Markdown. Если есть вложение, основной текст находится в нём."
 ].into_iter().map(String::from).collect()}
    }
}
pub struct LetterView {
    pub id: String,
    pub date: String,
    pub status: String,
    pub note: String,
    pub subject: String,
    pub sender: String,
    pub original: String,
    pub draft: String,
    pub published_slug: String,
    pub post_id: String,
    pub blog: bool,
    pub max_status: String,
    pub focused: bool,
    pub retry: bool,
}
#[derive(Template)]
#[template(path = "editorial_mail.html")]
pub struct EditorialMailTemplate {
    pub lang: String,
    pub revision: i64,
    pub c: MailOptions,
    pub password: bool,
    pub report: String,
    pub checked: String,
    pub rows: Vec<LetterView>,
    pub labels: Vec<String>,
    pub before: String,
}

#[test]
fn mail_desk_escapes_letter_and_preserves_controls() {
    let mut c = MailOptions::default();
    c.enabled = true;
    let page = EditorialMailTemplate {
        lang: "ru".into(),
        revision: 1,
        c,
        password: true,
        report: "Подключение работает".into(),
        checked: "12:05".into(),
        rows: vec![LetterView {
            id: "1".into(),
            date: "12:05".into(),
            status: "Ожидает решения".into(),
            note: String::new(),
            subject: "[Доработать] Товары и варианты <script>test</script>".into(),
            sender: "editor@example.org".into(),
            original: "Черновик <b>текст</b>".into(),
            draft: String::new(),
            published_slug: String::new(),
            post_id: String::new(),
            blog: true,
            max_status: String::new(),
            focused: false,
            retry: true,
        }],
        before: String::new(),
        labels: [
            "Без префикса",
            "Статья",
            "Новость",
            "Обзор",
            "Инструкция",
            "Доработать",
        ]
        .into_iter()
        .map(String::from)
        .collect(),
    }
    .render()
    .unwrap();
    assert!(!page.contains("<script>test") && !page.contains("<b>текст"));
    assert!(page.contains("name=\"p5\"") && page.contains("Подготовить материал"));
    if let Some(path) = std::env::var_os("MIRO_MAIL_UI_FIXTURE") {
        std::fs::write(path, page).unwrap();
    }
}

#[test]
fn older_mailboxes_do_not_consent_to_publication() {
    let c: MailOptions =
        serde_json::from_str(r#"{"enabled":true,"automatic":true,"max_publish":true}"#).unwrap();
    assert!(!c.publish_copy);
    assert_eq!(c.copy_missing, "generate");
    let d = c.distribution;
    assert!(d.mail_max && d.mail_tg && d.mail_vk && d.blog_max && d.blog_tg && d.blog_vk);
    assert!(d.adapt && d.report && d.retry);
    assert_eq!(
        (d.mail_dzen.as_str(), d.blog_dzen.as_str()),
        ("publish", "publish")
    );
}
