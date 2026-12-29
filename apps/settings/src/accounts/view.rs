//! Live counterparts of the profile and account list in PinkPie frames 6609 and 6706.
use super::*;
use gtk::gdk::prelude::GdkContextExt;
use gtk::{
    Align, Box as Column, Button, Entry, Label,
    Orientation::{Horizontal, Vertical},
    ResponseType,
};

impl User {
    fn display_name(&self) -> &str {
        if self.name.trim().is_empty() {
            &self.login
        } else {
            &self.name
        }
    }
    fn role(&self) -> &'static str {
        if self.admin {
            "Администратор"
        } else {
            "Пользователь"
        }
    }
}

fn label(text: &str, class: &str) -> Label {
    let l = Label::new(Some(text));
    l.set_xalign(0.);
    l.style_context().add_class(class);
    l
}

fn clipped(text: &str, class: &str) -> Label {
    let l = label(text, class);
    l.set_ellipsize(gtk::pango::EllipsizeMode::End);
    l.set_max_width_chars(1);
    l.set_tooltip_text(Some(text));
    l
}

fn icon(name: &str, size: i32) -> gtk::Image {
    let image = gtk::Image::from_icon_name(Some(name), gtk::IconSize::Button);
    image.set_pixel_size(size);
    image
}

fn button(class: &str, text: &str, symbol: &str) -> Button {
    let b = Button::new();
    b.style_context().add_class(class);
    let line = Column::new(Horizontal, 6);
    if !symbol.is_empty() {
        line.add(&icon(symbol, 16));
    }
    if !text.is_empty() {
        line.add(&label(text, "caption"));
    }
    b.add(&line);
    b.set_valign(Align::Center);
    b
}

fn avatar(u: &User, size: i32, preview: Option<gtk::gdk_pixbuf::Pixbuf>) -> gtk::Overlay {
    let avatar = gtk::Overlay::new();
    let area = gtk::DrawingArea::new();
    area.set_size_request(size, size);
    area.style_context().add_class("monogram");
    avatar.set_valign(Align::Center);
    avatar.add(&area);
    let initial = u
        .display_name()
        .chars()
        .next()
        .unwrap_or('?')
        .to_uppercase()
        .to_string();
    let letter = label(
        &initial,
        if size > 48 {
            "large-initial"
        } else {
            "initial"
        },
    );
    letter.set_halign(Align::Center);
    letter.set_margin_top(size / 8);
    avatar.add_overlay(&letter);
    // Keep an unreadable or missing AccountsService image on the same fallback as an unset one.
    let photo = Rc::new(RefCell::new(preview));
    letter.set_no_show_all(photo.borrow().is_some());
    if !u.icon.is_empty() && photo.borrow().is_none() {
        let path = PathBuf::from(&u.icon);
        let photo = photo.clone();
        let weak = area.downgrade();
        glib::MainContext::default().spawn_local(async move {
            if let Ok(pix) = photo::load(&path, size * 2).await
                && let Some(area) = weak.upgrade()
            {
                photo.replace(Some(pix));
                letter.set_no_show_all(true);
                letter.hide();
                area.queue_draw();
            }
        });
    }
    area.connect_draw(move |area, cr| {
        let s = f64::from(size);
        if let Some(photo) = photo.borrow().as_ref() {
            let (w, h) = (f64::from(photo.width()), f64::from(photo.height()));
            cr.arc(s / 2., s / 2., s / 2., 0., std::f64::consts::TAU);
            cr.clip();
            cr.translate(s / 2., s / 2.);
            let scale = s / w.min(h);
            cr.scale(scale, scale);
            cr.set_source_pixbuf(photo, -w / 2., -h / 2.);
            let _ = cr.paint();
        } else {
            // Cat ears and head from the profile monogram, scaled for account rows.
            cr.scale(s, s);
            GdkContextExt::set_source_rgba(cr, &area.style_context().color(area.state_flags()));
            cr.move_to(0.10, 0.42);
            cr.curve_to(0.10, -0.10, 0.15, -0.02, 0.39, 0.16);
            cr.line_to(0.61, 0.16);
            cr.curve_to(0.85, -0.02, 0.90, -0.10, 0.90, 0.42);
            cr.close_path();
            cr.translate(0.5, 0.56);
            cr.scale(0.47, 0.42);
            cr.new_sub_path();
            cr.arc(0., 0., 1., 0., std::f64::consts::TAU);
            let _ = cr.fill();
        }
        glib::Propagation::Proceed
    });
    avatar
}

fn clear(body: &Column) {
    for w in body.children() {
        body.remove(&w);
    }
    if let Some(viewport) = body
        .ancestor(gtk::ScrolledWindow::static_type())
        .and_then(|w| w.downcast::<gtk::ScrolledWindow>().ok())
    {
        viewport.vadjustment().set_value(0.);
    }
}

fn notice(body: &Column, text: &str) -> Label {
    let message = label(text, "notice");
    message.set_line_wrap(true);
    message.set_line_wrap_mode(gtk::pango::WrapMode::WordChar);
    message.set_max_width_chars(40);
    message.set_no_show_all(true);
    message.set_visible(!text.is_empty());
    body.add(&message);
    message
}

fn error(message: &Label, text: &str) {
    message.style_context().add_class("failure");
    message.set_text(text);
    message.show();
}

// The profile tab follows the session UID. The directory can drill down to any local account.
#[derive(Clone, Copy)]
enum Page {
    Mine,
    Directory,
    Account(u64),
}

pub fn show(body: &Column, profile: bool) {
    body.style_context().add_class("accounts");
    body.set_spacing(12);
    reload(body, if profile { Page::Mine } else { Page::Directory }, "");
}

fn reload(body: &Column, page: Page, status: &'static str) {
    clear(body);
    let message = notice(body, "Загрузка профилей…");
    let weak = body.downgrade();
    glib::MainContext::default().spawn_local(async move {
        let result = gio::spawn_blocking(|| Service::connect()?.list()).await;
        let Some(body) = weak.upgrade() else { return };
        if message.parent().is_none() {
            return;
        }
        match result {
            Ok(Ok(users)) => render(&body, page, users.into(), status),
            other => {
                let reason = match other {
                    Ok(Err(e)) => e,
                    _ => "Не удалось загрузить пользователей".into(),
                };
                error(&message, &reason);
                let retry = button("secondary", "Повторить", "view-refresh-symbolic");
                retry.set_halign(Align::Start);
                retry.connect_clicked(glib::clone!(@weak body=>move |_|reload(&body,page,status)));
                body.add(&retry);
                retry.show_all();
            }
        }
    });
}

type Users = Rc<[User]>;
fn render(body: &Column, page: Page, users: Users, status: &str) {
    clear(body);
    let message = notice(body, status);
    let selected = match page {
        Page::Mine => users.iter().find(|u| u.own()),
        Page::Account(uid) => users.iter().find(|u| u.uid == uid),
        Page::Directory => None,
    };
    if let Some(u) = selected {
        profile(body, page, u, users.clone(), &message);
    } else if matches!(page, Page::Mine) {
        error(&message, "Текущая учётная запись не найдена");
        body.add(&refresh(body, page));
    } else {
        directory(body, users);
    }
    body.show_all();
}

fn refresh(body: &Column, page: Page) -> Button {
    let b = button("quiet", "", "view-refresh-symbolic");
    b.set_tooltip_text(Some("Обновить список"));
    b.connect_clicked(glib::clone!(@weak body=>move |_|reload(&body,page,"")));
    b
}

fn directory(body: &Column, users: Users) {
    let head = Column::new(Horizontal, 6);
    head.pack_start(&label("Локальные записи", "section"), true, true, 0);
    head.add(&refresh(body, Page::Directory));
    let add = button("primary", "Добавить", "list-add-symbolic");
    add.connect_clicked(glib::clone!(@weak body,@strong users=>move |_|editor(&body,Page::Directory,&users,Edit::Create)));
    head.add(&add);
    body.add(&head);
    if users.is_empty() {
        body.add(&label("Нет локальных учётных записей", "subtle"));
    }
    for u in users.iter() {
        let open = Button::new();
        open.style_context().add_class("account-row");
        let row = Column::new(Horizontal, 12);
        row.add(&avatar(u, 42, None));
        let id = Column::new(Vertical, 2);
        id.pack_start(&clipped(u.display_name(), "item-title"), true, true, 0);
        id.add(&clipped(&format!("@{}", u.login), "subtle"));
        row.pack_start(&id, true, true, 0);
        let role = Column::new(Vertical, 2);
        role.set_valign(Align::Center);
        role.add(&label(u.role(), "role"));
        if u.locked {
            role.add(&label("Вход закрыт", "failure"));
        } else if u.own() {
            role.add(&label("Текущий сеанс", "subtle"));
        }
        row.add(&role);
        row.add(&icon("go-next-symbolic", 16));
        open.add(&row);
        let uid = u.uid;
        open.connect_clicked(glib::clone!(@weak body,@strong users=>move |_|render(&body,Page::Account(uid),users.clone(),"")));
        body.add(&open);
    }
}

fn item(body: &Column, symbol: &str, title: &str, subtitle: &str) -> Button {
    let b = Button::new();
    b.style_context().add_class("account-row");
    let line = Column::new(Horizontal, 12);
    let glyph = icon(symbol, 18);
    glyph.style_context().add_class("glyph");
    glyph.set_valign(Align::Center);
    line.add(&glyph);
    let texts = Column::new(Vertical, 2);
    texts.add(&label(title, "item-title"));
    texts.add(&clipped(subtitle, "subtle"));
    line.pack_start(&texts, true, true, 0);
    line.add(&icon("go-next-symbolic", 16));
    b.add(&line);
    body.add(&b);
    b
}

fn profile(body: &Column, page: Page, u: &User, users: Users, message: &Label) {
    if matches!(page, Page::Account(_)) {
        let back = button("quiet", "Все учётные записи", "go-previous-symbolic");
        back.set_halign(Align::Start);
        back.connect_clicked(glib::clone!(@weak body,@strong users=>move |_|render(&body,Page::Directory,users.clone(),"")));
        body.add(&back);
    }
    let card = Column::new(Horizontal, 16);
    card.style_context().add_class("identity");
    let submit = submitter(body, page, message);
    let photo = Button::new();
    photo.style_context().add_class("avatar");
    photo.add(&avatar(u, 76, None));
    photo.set_tooltip_text(Some("Выберите фото или перетащите его сюда"));
    card.add(&photo);
    let info = Column::new(Vertical, 3);
    let name_line = Column::new(Horizontal, 5);
    let title = clipped(u.display_name(), "display-name");
    title.set_max_width_chars(32);
    name_line.pack_start(&title, false, false, 0);
    let name = button("quiet", "", "document-edit-symbolic");
    name.set_tooltip_text(Some("Изменить имя"));
    name.connect_clicked(glib::clone!(@weak body,@strong users,@strong u=>move |_|editor(&body,page,&users,Edit::Name(u.clone()))));
    name_line.add(&name);
    info.add(&name_line);
    info.add(&clipped(
        &format!("@{}  ·  {}", u.login, u.role()),
        "subtle",
    ));
    let choose = button("photo", "Сменить фото", "camera-photo-symbolic");
    choose.set_halign(Align::Start);
    info.add(&choose);
    card.pack_start(&info, true, true, 0);
    body.add(&card);
    photo_controls(&card, [&photo, &choose], body, page, u, &users, message);
    let password = item(
        body,
        "changes-prevent-symbolic",
        "Изменить пароль",
        "Для входа в систему",
    );
    password.connect_clicked(glib::clone!(@weak body,@strong users,@strong u=>move |_|editor(&body,page,&users,Edit::Password(u.clone()))));
    if u.own() {
        return;
    }
    body.add(&label("Управление доступом", "section"));
    let actions = [
        (
            "security-high-symbolic",
            "Тип учётной записи",
            u.role(),
            if u.admin {
                "Снять права администратора"
            } else {
                "Назначить администратором"
            },
            Change::Role,
        ),
        (
            "system-lock-screen-symbolic",
            "Вход в систему",
            if u.locked {
                "Заблокирован"
            } else {
                "Разрешён"
            },
            if u.locked {
                "Разрешить вход"
            } else {
                "Заблокировать вход"
            },
            Change::Lock,
        ),
        (
            "user-trash-symbolic",
            "Удалить учётную запись",
            "Домашняя папка сохранится",
            "Удалить учётную запись",
            Change::Delete,
        ),
    ];
    for (symbol, title, detail, action, change) in actions {
        let blocked = check(&users, u, &change).err();
        let b = item(body, symbol, title, blocked.as_deref().unwrap_or(detail));
        if matches!(change, Change::Delete) {
            b.style_context().add_class("remove");
        }
        if let Some(reason) = blocked {
            b.set_sensitive(false);
            b.set_tooltip_text(Some(&reason));
            continue;
        }
        let (u, submit) = (u.clone(), submit.clone());
        b.connect_clicked(move |b| {
            let Some(parent) = b
                .toplevel()
                .and_then(|w| w.downcast::<gtk::ApplicationWindow>().ok())
            else {
                return;
            };
            let dialog = prompt::Prompt::new(&parent, &format!("{action} для @{}?", u.login));
            if matches!(change, Change::Delete) {
                dialog.set_secondary_text(Some(
                    "Файлы в домашней папке останутся на этом компьютере.",
                ));
            }
            dialog.add_button("Отмена", ResponseType::Cancel);
            dialog.add_button("Подтвердить", ResponseType::Accept);
            let (u, submit, change) = (u.clone(), submit.clone(), change.clone());
            dialog.connect_response(move |w, r| {
                w.close();
                if r == ResponseType::Accept {
                    submit(Action::Edit(u.clone(), change.clone()));
                }
            });
            dialog.show_all();
        });
    }
}

type Submit = Rc<dyn Fn(Action)>;
fn submitter(body: &Column, page: Page, status: &Label) -> Submit {
    Rc::new(glib::clone!(@weak body,@weak status=>move |action:Action|{
        // A non-modal prompt may outlive its originating page.
        if !body.is_sensitive() || status.parent().is_none(){return}
        let page=if matches!(action,Action::Edit(_,Change::Delete)){Page::Directory}else{page};
        body.set_sensitive(false);
        status.style_context().remove_class("failure");
        status.set_text("Сохранение…");
        status.show();
        let body=body.downgrade();
        glib::MainContext::default().spawn_local(async move{
            let result=gio::spawn_blocking(move||Service::connect()?.execute(action)).await;
            if let Some(body)=body.upgrade(){
                body.set_sensitive(true);
                match result{
                    Ok(Ok(()))=>reload(&body,page,"Изменения сохранены"),
                    Ok(Err(e))=>error(&status,&e),
                    Err(_)=>error(&status,"Служба недоступна"),
                }
            }
        });
    }))
}

fn photo_controls(
    card: &Column,
    buttons: [&Button; 2],
    body: &Column,
    page: Page,
    u: &User,
    users: &Users,
    message: &Label,
) {
    let preview = Rc::new(
        glib::clone!(@weak body,@weak message,@strong u,@strong users=>move |path:Reply<PathBuf>|{
            if !body.is_sensitive() || message.parent().is_none(){return}
            let path=match path {Ok(p)=>p,Err(e)=>{error(&message,&e);return}};
            let weak=body.downgrade();
            let (u,users)=(u.clone(),users.clone());
            body.set_sensitive(false);
            glib::MainContext::default().spawn_local(async move{
                let result=photo::load(&path,512).await.and_then(photo::square);
                let Some(body)=weak.upgrade() else{return};
                body.set_sensitive(true);
                match result {
                    Ok(pix)=>photo_preview(&body,page,&u,users,pix),
                    Err(e)=>error(&message,&e)
                }
            });
        }),
    );
    for target in buttons {
        let preview = preview.clone();
        target.connect_clicked(move |b| {
            let Some(parent) = b.toplevel().and_then(|w| w.downcast::<gtk::Window>().ok()) else {
                return;
            };
            let preview = preview.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Some(path) = photo::choose(&parent).await {
                    preview(Ok(path));
                }
            });
        });
    }
    photo::drop_target(card, move |result| preview(result));
}

fn photo_preview(body: &Column, page: Page, u: &User, users: Users, pix: gtk::gdk_pixbuf::Pixbuf) {
    clear(body);
    let form = Column::new(Vertical, 16);
    form.style_context().add_class("editor");
    body.add(&form);
    let title = clipped(&format!("Фото профиля  ·  @{}", u.login), "item-title");
    form.add(&title);
    let image = avatar(u, 160, Some(pix.clone()));
    image.set_halign(Align::Center);
    form.add(&image);
    let status = notice(&form, "");
    let actions = Column::new(Horizontal, 8);
    actions.set_halign(Align::Center);
    let cancel = button("secondary", "Отмена", "");
    let save = button("primary", "Сохранить", "");
    cancel.connect_clicked(glib::clone!(@weak body=>move |_|render(&body,page,users.clone(),"")));
    let submit = submitter(body, page, &status);
    save.connect_clicked(
        glib::clone!(@strong u=>move |_|match pix.save_to_bufferv("png",&[]){
            Ok(bytes)=>submit(Action::Edit(u.clone(),Change::Icon(bytes))),
            Err(_)=>error(&status,"Не удалось подготовить фото")
        }),
    );
    actions.add(&cancel);
    actions.add(&save);
    form.add(&actions);
    body.show_all();
}
enum Edit {
    Create,
    Name(User),
    Password(User),
}
fn field(title: &str, placeholder: &str, secret: bool) -> (Column, Entry) {
    let group = Column::new(Vertical, 6);
    let entry = Entry::new();
    entry.set_width_chars(6);
    entry.set_placeholder_text(Some(placeholder));
    let caption = label(title, "field");
    caption.set_mnemonic_widget(Some(&entry));
    group.add(&caption);
    if secret {
        entry.set_visibility(false);
        entry.set_input_purpose(gtk::InputPurpose::Password);
    }
    group.add(&entry);
    (group, entry)
}

fn editor(body: &Column, page: Page, users: &Users, edit: Edit) {
    clear(body);
    let (heading, subtitle, action) = match &edit {
        Edit::Create => (
            "Новый пользователь",
            "Права администратора можно назначить после создания.".to_owned(),
            "Создать",
        ),
        Edit::Name(u) => (
            "Отображаемое имя",
            format!("Логин @{} останется прежним.", u.login),
            "Сохранить",
        ),
        Edit::Password(u) => (
            "Изменить пароль",
            format!("{}  ·  @{}", u.display_name(), u.login),
            "Сохранить",
        ),
    };
    let form = Column::new(Vertical, 14);
    form.style_context().add_class("editor");
    body.add(&form);
    let header = Column::new(Vertical, 4);
    header.add(&label(heading, "display-name"));
    let hint = label(&subtitle, "subtle");
    hint.set_line_wrap(true);
    hint.set_line_wrap_mode(gtk::pango::WrapMode::WordChar);
    hint.set_max_width_chars(38);
    header.add(&hint);
    form.add(&header);
    let (name_field, name) = field("Имя", "Например, Мия", false);
    let (login_field, login) = field("Логин", "mia", false);
    login.set_max_length(32);
    let (password_field, password) = field("Новый пароль", "От 8 символов", true);
    let (repeat_field, repeat) = field("Повтор пароля", "Ещё раз", true);
    let mut fields = Vec::new();
    if matches!(edit, Edit::Create) {
        let line = Column::new(Horizontal, 12);
        line.set_homogeneous(true);
        line.add(&name_field);
        line.add(&login_field);
        form.add(&line);
        fields.extend([&name, &login]);
    }
    if let Edit::Name(u) = &edit {
        name.set_text(&u.name);
        form.add(&name_field);
        fields.push(&name);
    } else {
        let line = Column::new(Horizontal, 12);
        line.set_homogeneous(true);
        line.add(&password_field);
        line.add(&repeat_field);
        form.add(&line);
        fields.extend([&password, &repeat]);
    }
    let status = notice(&form, "");
    let submit = submitter(body, page, &status);
    let actions = Column::new(Horizontal, 8);
    actions.set_halign(Align::End);
    let cancel = button("secondary", "Отмена", "");
    let save = button("primary", action, "");
    actions.add(&cancel);
    actions.add(&save);
    form.add(&actions);
    cancel.connect_clicked(
        glib::clone!(@weak body,@strong users=>move |_|render(&body,page,users.clone(),"")),
    );
    for pair in fields.windows(2) {
        let next = pair[1].clone();
        pair[0].connect_activate(move |_| next.grab_focus());
    }
    fields
        .last()
        .unwrap()
        .connect_activate(glib::clone!(@weak save=>move |_|save.emit_clicked()));
    body.show_all();
    fields[0].grab_focus();
    save.connect_clicked(move |_|{
        if let Edit::Name(u)=&edit {
            let new=name.text().trim().to_owned();
            if new==u.name {cancel.emit_clicked();return}
            submit(Action::Edit(u.clone(),Change::Name(new)));
            return
        }
        let id=login.text();
        if matches!(edit,Edit::Create) && !valid_login(&id) {
            error(&status,"Начните логин с маленькой латинской буквы. Допустимы a–z, 0–9, дефис и подчёркивание.");
            login.grab_focus();return
        }
        if password.text().chars().count()<8 {
            error(&status,"Пароль должен содержать не менее 8 символов.");
            password.grab_focus();return
        }
        if password.text()!=repeat.text() {
            error(&status,"Пароли не совпадают.");
            repeat.grab_focus();return
        }
        let secret=password.text().to_string();
        password.set_text("");repeat.set_text("");
        submit(match &edit{
            Edit::Create=>Action::Create(id.into(),name.text().trim().into(),secret),
            Edit::Password(u)=>Action::Edit(u.clone(),Change::Password(secret)),
            Edit::Name(_)=>unreachable!()
        });
    });
}

#[test]
#[ignore = "offscreen GTK preview with sample profiles"]
fn preview_accounts() {
    gtk::init().unwrap();
    let filter = photo::filter();
    assert!(filter.name().unwrap().starts_with("Изображения (PNG"));
    for (mime, accepted) in [
        ("image/png", true),
        ("image/jpeg", true),
        ("text/plain", false),
    ] {
        assert_eq!(
            filter.filter(&gtk::FileFilterInfo::new(None, None, None, Some(mime))),
            accepted
        );
    }
    let uid = u64::from(unsafe { getuid() });
    let sample = |i: u64, name: &str, login: &str| User {
        uid: uid + i,
        path: String::new(),
        name: name.into(),
        login: login.into(),
        admin: i == 0,
        locked: i == 2,
        icon: String::new(),
    };
    let users: Users = vec![
        sample(0, "Мия", "mia"),
        sample(1, "Рэн", "ren"),
        sample(2, "Александра Кузнецова", "alexandra"),
    ]
    .into();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../Design/PinkPie");
    let context = glib::MainContext::default();
    let path = root.join("WallPaper/pinkpie-nya-cel-centered.png");
    let pix = context.block_on(photo::load(&path, 512)).unwrap();
    let preview = photo::square(pix).unwrap();
    assert_eq!((preview.width(), preview.height()), (256, 256));
    assert!(
        context
            .block_on(photo::load(&root.join("theme.json"), 512))
            .is_err()
    );
    let model = Rc::new(RefCell::new(Model::load(&root).unwrap()));
    let overlay = gtk::Overlay::new();
    let canvas = gtk::DrawingArea::new();
    canvas.connect_draw(glib::clone!(@strong model=>move |widget,cr|{
        let m=model.borrow();
        scene::Scene{design:&m.design,state:&m.state,widget,cr,square:false,front:&m.config.window_layout[&m.frame].top}.draw(m.frame,true);
        glib::Propagation::Proceed
    }));
    overlay.add(&canvas);
    let window = gtk::OffscreenWindow::new();
    window.add(&overlay);
    let styles = hotkeys::Panel::new(&overlay);
    let panel = details::Panel::new(&overlay);
    let body = Column::new(Vertical, 12);
    body.style_context().add_class("accounts");
    panel.preview(&body);
    window.show_all();
    for theme in [
        "theme",
        "Themes/ShadowPink",
        "Themes/DarkOcean",
        "Themes/BlueSea",
    ] {
        let palette = uwu_preferences::read_theme(&root.join(format!("{theme}.json"))).unwrap();
        styles.theme(&palette);
        model.borrow_mut().state.palette = Some(design::PaletteMap::new(&palette));
        for width in [1000, 680] {
            canvas.set_size_request(width, 610);
            for (name, frame) in [
                ("profile", 6609),
                ("list", 6706),
                ("create", 6706),
                ("access", 6706),
                ("password", 6609),
                ("photo", 6609),
                ("name", 6609),
            ] {
                {
                    let mut m = model.borrow_mut();
                    m.frame = frame;
                    m.sidebar_width = Some(if width == 680 { 260. } else { 232. });
                    m.rebuild(
                        Rect {
                            x: 0.,
                            y: 0.,
                            w: width.into(),
                            h: 610.,
                        },
                        width.into(),
                        610.,
                    );
                    panel.place(&m);
                }
                let start = std::time::Instant::now();
                match name {
                    "photo" => {
                        photo_preview(&body, Page::Mine, &users[0], users.clone(), preview.clone());
                    }
                    "profile" => render(&body, Page::Mine, users.clone(), ""),
                    "list" => render(&body, Page::Directory, users.clone(), ""),
                    "name" => editor(&body, Page::Mine, &users, Edit::Name(users[0].clone())),
                    "create" => editor(&body, Page::Directory, &users, Edit::Create),
                    "access" => render(&body, Page::Account(uid + 1), users.clone(), ""),
                    _ => editor(&body, Page::Mine, &users, Edit::Password(users[0].clone())),
                }
                canvas.queue_draw();
                let elapsed = start.elapsed();
                glib::MainContext::default()
                    .block_on(glib::timeout_future(Duration::from_millis(55)));
                let scroll = panel.viewport();
                eprintln!(
                    "{theme} {width} {name} {elapsed:?} {}x{} / {}",
                    body.allocated_width(),
                    body.allocated_height(),
                    scroll.page_size()
                );
                assert!(scroll.upper() <= scroll.page_size() + 1.);
                assert!(body.is_mapped());
                if let Some(dir) = std::env::var_os("UWU_PREVIEW_DIR") {
                    let file = format!("{}-{width}-{name}.png", theme.rsplit('/').next().unwrap());
                    window
                        .pixbuf()
                        .unwrap()
                        .new_subpixbuf(0, 0, width, 610)
                        .savev(PathBuf::from(dir).join(file), "png", &[])
                        .unwrap();
                }
            }
        }
    }
}

/// Receiver for the compositor's repeat_launch_wayland test. No system
/// account is loaded and the save button is never pressed.
#[test]
#[ignore = "run as a Wayland client of repeat_launch_wayland"]
fn avatar_drop_receiver() {
    assert_eq!(std::env::var("UWU_MOCK_NETWORK").as_deref(), Ok("1"));
    gtk::init().unwrap();
    let user = User {
        uid: u64::from(unsafe { getuid() }),
        path: String::new(),
        name: "Тест".into(),
        login: "test".into(),
        admin: false,
        locked: false,
        icon: String::new(),
    };
    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_decorated(false);
    window.set_default_size(520, 360);
    let body = Column::new(Vertical, 12);
    body.style_context().add_class("accounts");
    window.add(&body);
    render(&body, Page::Mine, vec![user].into(), "");
    window.show_all();
    let start = std::time::Instant::now();
    loop {
        glib::MainContext::default().block_on(glib::timeout_future(Duration::from_millis(20)));
        if body
            .children()
            .iter()
            .any(|w| w.style_context().has_class("editor"))
        {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "No avatar preview after file drop"
        );
    }
    window.close();
}
