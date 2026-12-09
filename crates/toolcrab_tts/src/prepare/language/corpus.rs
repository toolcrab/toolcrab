//! Sentences in the seven Latin languages and a few others, for the detector tests.

use super::Language::{self, De, En, Es, Fr, It, Other, Pt, Tr};

/// Short Latin sentences (3–6 words) per language; the last ones of each hold digits.
pub(super) const SHORT: &[(Language, [&str; 10])] = &[
    (
        En,
        [
            "The meeting starts at noon.",
            "Please close the door.",
            "We will be there soon.",
            "My brother works here.",
            "The weather is nice today.",
            "She reads every evening.",
            "This road is closed.",
            "I bought 3 new books.",
            "It costs 25 dollars.",
            "Call me after 5 pm.",
        ],
    ),
    (
        De,
        [
            "Das Treffen beginnt am Mittag.",
            "Bitte schließen Sie die Tür.",
            "Wir sind bald da.",
            "Mein Bruder arbeitet hier.",
            "Das Wetter ist heute schön.",
            "Sie liest jeden Abend.",
            "Diese Straße ist gesperrt.",
            "Ich habe 3 Bücher gekauft.",
            "Es kostet 25 Euro.",
            "Ruf mich nach 17 Uhr an.",
        ],
    ),
    (
        Es,
        [
            "La reunión empieza al mediodía.",
            "Por favor, cierra la puerta.",
            "Llegaremos muy pronto.",
            "Mi hermano trabaja aquí.",
            "Hoy hace buen tiempo.",
            "Ella lee cada noche.",
            "Esta calle está cerrada.",
            "Compré 3 libros nuevos.",
            "Cuesta 25 euros.",
            "Llámame después de las 5.",
        ],
    ),
    (
        Fr,
        [
            "La réunion commence à midi.",
            "Fermez la porte, s'il vous plaît.",
            "Nous arrivons bientôt.",
            "Mon frère travaille ici.",
            "Il fait beau aujourd'hui.",
            "Elle lit chaque soir.",
            "Cette rue est fermée.",
            "J'ai acheté 3 livres.",
            "Ça coûte 25 euros.",
            "Appelle-moi après 17 heures.",
        ],
    ),
    (
        It,
        [
            "La riunione inizia a mezzogiorno.",
            "Per favore, chiudi la porta.",
            "Arriveremo presto.",
            "Mio fratello lavora qui.",
            "Oggi fa bel tempo.",
            "Lei legge ogni sera.",
            "Questa strada è chiusa.",
            "Ho comprato 3 libri nuovi.",
            "Costa 25 euro.",
            "Chiamami dopo le 17.",
        ],
    ),
    (
        Pt,
        [
            "A reunião começa ao meio-dia.",
            "Por favor, feche a porta.",
            "Chegaremos em breve.",
            "Meu irmão trabalha aqui.",
            "Hoje o tempo está bom.",
            "Ela lê todas as noites.",
            "Esta rua está fechada.",
            "Comprei 3 livros novos.",
            "Custa 25 reais.",
            "Me liga depois das 17h.",
        ],
    ),
    (
        Tr,
        [
            "Toplantı öğlen başlıyor.",
            "Lütfen kapıyı kapatın.",
            "Yakında orada olacağız.",
            "Kardeşim burada çalışıyor.",
            "Bugün hava çok güzel.",
            "O her akşam okur.",
            "Bu yol kapalı.",
            "3 yeni kitap aldım.",
            "Fiyatı 25 lira.",
            "Beni saat 5'ten sonra ara.",
        ],
    ),
];

/// Sentences of 8–16 words.
pub(super) const LONG: &[(Language, &str)] = &[
    (
        En,
        "We moved the release to next Tuesday because the client asked for a new block.",
    ),
    (
        En,
        "The team checked every page of the store and fixed 12 bugs in the cart.",
    ),
    (
        De,
        "Wir haben die Veröffentlichung auf nächsten Dienstag verschoben, weil der Kunde einen neuen Block wollte.",
    ),
    (
        De,
        "Wenn alles gut geht, öffnet der Laden Anfang des Monats.",
    ),
    (
        Es,
        "Pasamos el lanzamiento al próximo martes porque el cliente pidió un bloque nuevo.",
    ),
    (
        Es,
        "El equipo revisó todas las páginas de la tienda y corrigió 12 errores en el carrito.",
    ),
    (
        Fr,
        "Nous avons repoussé la sortie à mardi prochain, car le client a demandé un nouveau bloc.",
    ),
    (
        Fr,
        "L'équipe a vérifié chaque page de la boutique et corrigé 12 erreurs dans le panier.",
    ),
    (
        It,
        "Abbiamo spostato il rilascio a martedì prossimo perché il cliente ha chiesto un nuovo blocco.",
    ),
    (
        It,
        "Se tutto va bene, il negozio aprirà all'inizio del mese.",
    ),
    (
        Pt,
        "A equipe verificou todas as páginas da loja e corrigiu 12 erros no carrinho.",
    ),
    (
        Pt,
        "Por favor, me mande o relatório até sexta para eu ler no fim de semana.",
    ),
    (
        Tr,
        "Müşteri yeni bir blok istediği için yayını gelecek salıya erteledik.",
    ),
    (
        Tr,
        "Lütfen raporu cumaya kadar gönder ki hafta sonu okuyabileyim.",
    ),
    (
        Other,
        "Przesunęliśmy wydanie na przyszły wtorek, bo klient poprosił o nowy blok.",
    ),
    (
        Other,
        "Het team heeft elke pagina van de winkel gecontroleerd en 12 fouten in de winkelwagen opgelost.",
    ),
];

/// Paragraphs; Polish, Dutch and Swedish must come out as Other.
pub(super) const PARAGRAPHS: &[(Language, &str)] = &[
    (
        En,
        "The shop opened in 2019 and quickly became popular in the neighbourhood. Every morning the owner bakes fresh bread and sells coffee to people on their way to work. Last year he hired two more people, because the queue in front of the door was getting too long.",
    ),
    (
        De,
        "Der Laden wurde 2019 eröffnet und war schnell in der Nachbarschaft beliebt. Jeden Morgen backt der Besitzer frisches Brot und verkauft Kaffee an Leute auf dem Weg zur Arbeit. Letztes Jahr hat er zwei weitere Mitarbeiter eingestellt, weil die Schlange vor der Tür zu lang wurde.",
    ),
    (
        Es,
        "La tienda abrió en 2019 y pronto se hizo popular en el barrio. Cada mañana el dueño hornea pan fresco y vende café a la gente que va al trabajo. El año pasado contrató a dos personas más, porque la cola delante de la puerta era demasiado larga.",
    ),
    (
        Fr,
        "La boutique a ouvert en 2019 et elle est vite devenue populaire dans le quartier. Chaque matin, le propriétaire cuit du pain frais et vend du café aux gens qui vont au travail. L'année dernière, il a embauché deux personnes de plus, car la file devant la porte devenait trop longue.",
    ),
    (
        It,
        "Il negozio ha aperto nel 2019 ed è diventato presto famoso nel quartiere. Ogni mattina il proprietario prepara il pane fresco e vende il caffè a chi va al lavoro. L'anno scorso ha assunto altre due persone, perché la fila davanti alla porta era diventata troppo lunga.",
    ),
    (
        Pt,
        "A loja abriu em 2019 e logo ficou popular no bairro. Todas as manhãs o dono assa pão fresco e vende café para as pessoas a caminho do trabalho. No ano passado ele contratou mais duas pessoas, porque a fila na frente da porta estava ficando longa demais.",
    ),
    (
        Tr,
        "Dükkan 2019 yılında açıldı ve kısa sürede mahallede çok sevildi. Sahibi her sabah taze ekmek pişiriyor ve işe giden insanlara kahve satıyor. Geçen yıl iki kişi daha işe aldı, çünkü kapının önündeki kuyruk çok uzamıştı.",
    ),
    (
        Other,
        "Sklep został otwarty w 2019 roku i szybko stał się popularny w okolicy. Każdego ranka właściciel piecze świeży chleb i sprzedaje kawę ludziom idącym do pracy. W zeszłym roku zatrudnił jeszcze dwie osoby, bo kolejka przed drzwiami robiła się za długa.",
    ),
    (
        Other,
        "De winkel ging in 2019 open en werd al snel populair in de buurt. Elke ochtend bakt de eigenaar vers brood en verkoopt hij koffie aan mensen die naar hun werk gaan. Vorig jaar nam hij nog twee mensen aan, omdat de rij voor de deur te lang werd.",
    ),
    (
        Other,
        "Butiken öppnade 2019 och blev snabbt populär i grannskapet. Varje morgon bakar ägaren färskt bröd och säljer kaffe till folk på väg till jobbet. Förra året anställde han två personer till, eftersom kön framför dörren blev för lång.",
    ),
];
