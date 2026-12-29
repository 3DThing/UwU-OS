use super::*;
pub fn attach(root: &gtk::Box, stack: &gtk::Stack) -> impl Fn(&worker::Frame) + use<> {
    let cards = gtk::Box::new(Horizontal, 8);
    cards.set_homogeneous(true);
    root.pack_start(&cards, false, false, 0);
    let history: History = Default::default();
    let mut descriptions = vec![];
    let mut areas = vec![];
    let resources = gtk::Box::new(Vertical, 14);
    resources.set_border_width(12);
    let graphs = gtk::Stack::new();
    let cores = label("");
    cores.set_line_wrap(true);
    cores.set_max_width_chars(65);
    graphs.set_homogeneous(false);
    resources.pack_start(&graphs, true, true, 0);

    let more = gtk::Expander::new(Some("Загрузка по логическим процессорам"));
    more.add(&cores);
    for (resource, short, title) in [
        (Resource::Cpu, "ЦП", "Процессор"),
        (Resource::Ram, "ОЗУ", "Оперативная память"),
        (Resource::Disk, "Диск", "Диск"),
        (Resource::Network, "Сеть", "Сеть"),
        (Resource::Gpu, "ГП", "Графический процессор"),
    ] {
        let button = gtk::Button::new();
        button.style_context().add_class("card");
        let content = gtk::Box::new(Vertical, 4);
        button.set_tooltip_text(Some(title));
        let caption = label(short);
        content.add(&caption);
        let value = label("…");
        value.set_ellipsize(gtk::pango::EllipsizeMode::End);
        value.style_context().add_class("metric");
        content.add(&value);
        let area = chart(history.clone(), resource, 36);
        content.add(&area);
        button.add(&content);
        cards.add(&button);

        areas.push(area);
        let graph = chart(history.clone(), resource, 186);
        graph.set_tooltip_text(Some("Наведите указатель или нажимайте ← и → для просмотра значений. Escape сбрасывает выбор."));
        design::accessible(&graph, title);
        let pane = gtk::Box::new(Vertical, 12);
        let heading = label(title);
        heading.style_context().add_class("heading");
        let info = label("");
        info.set_selectable(true);
        info.set_line_wrap(true);
        info.set_max_width_chars(58);
        let timeline = gtk::Box::new(Horizontal, 0);
        timeline.style_context().add_class("hint");
        timeline.set_margin_start(82);
        timeline.pack_start(&label("60 секунд назад"), false, false, 0);
        timeline.pack_end(&label("Сейчас"), false, false, 0);
        pane.pack_start(&heading, false, false, 0);
        pane.pack_start(&graph, true, true, 0);
        pane.pack_start(&timeline, false, false, 0);
        pane.pack_start(&info, false, false, 0);
        if resource == Resource::Cpu {
            pane.pack_start(&more, false, false, 0);
        }
        graphs.add_named(&pane, title);
        descriptions.push((
            resource,
            value,
            title,
            heading,
            info,
            caption,
            button.clone(),
        ));
        areas.push(graph);
        let (stack, graphs) = (stack.clone(), graphs.clone());
        let weak = button.downgrade();
        let update = move |stack: &gtk::Stack, graphs: &gtk::Stack| {
            if let Some(b) = weak.upgrade() {
                let style = b.style_context();
                if stack.visible_child_name().as_deref() == Some("resources")
                    && graphs.visible_child_name().as_deref() == Some(title)
                {
                    style.add_class("active")
                } else {
                    style.remove_class("active")
                }
            }
        };
        let sync = update.clone();
        let weak_graphs = graphs.downgrade();
        stack.connect_visible_child_name_notify(move |s| {
            if let Some(g) = weak_graphs.upgrade() {
                sync(s, &g)
            }
        });
        let weak_stack = stack.downgrade();
        graphs.connect_visible_child_name_notify(move |g| {
            if let Some(s) = weak_stack.upgrade() {
                update(&s, g)
            }
        });
        button.connect_clicked(move |_| {
            stack.set_visible_child_name("resources");
            graphs.set_visible_child_name(title);
        });
    }

    stack.add_titled(&scroll(&resources), "resources", "Нагрузка");
    stack.connect_visible_child_name_notify(move |s| {
        cards.set_visible(matches!(
            s.visible_child_name().as_deref(),
            Some("resources" | "tasks")
        ))
    });
    move |frame| {
        *history.borrow_mut() = frame.history.clone();
        let s = &frame.snapshot;
        for (resource, l, title, heading, info, caption, card) in &descriptions {
            let i = *resource as usize;
            let unit = resource.unit(s.gpu_unit);
            let value = unit.format(s.values[i]);
            if l.is_mapped() {
                l.set_text(&value);
                card.set_tooltip_text(Some(&format!("{title} · {value}\n{}", s.info[i])));
                design::accessible(card, &format!("{title} {value}"));
                if *resource == Resource::Gpu {
                    caption.set_text(if s.gpu_unit == Unit::MHz && s.values[i].is_some() {
                        "Частота ГП"
                    } else {
                        "ГП"
                    });
                }
            }
            if !heading.is_mapped() {
                continue;
            }
            let name: &str = if *resource == Resource::Gpu {
                &s.gpu_title
            } else {
                title
            };
            if *resource == Resource::Gpu && s.values[i].is_none() {
                heading.set_text(title);
                info.set_text(&format!("{name}\n{}", s.info[i]));
            } else {
                heading.set_text(&format!("{name}   ·   {value}"));
                info.set_text(&s.info[i]);
            }
        }
        for a in &areas {
            if a.is_mapped() {
                a.queue_draw()
            }
        }
        if more.is_expanded() && more.is_mapped() {
            cores.set_text(
                &s.cores
                    .iter()
                    .map(|(i, v)| format!("Логический ЦП {}  {}", i, pct(*v)))
                    .collect::<Vec<_>>()
                    .join("     "),
            );
        }
    }
}
