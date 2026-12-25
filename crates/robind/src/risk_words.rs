//! Risk words in the languages of the voice list and Dutch, whatever language Robin listens in: a German page can be
//! open beside an English Robin. English itself is in `safety.rs`, which calls `said` for a label, a title or a
//! dialog's text. A word that is unsure (Dutch "boeken" books a trip and is also the noun) counts as a risk word.
use crate::listing::invisible;
use std::collections::HashMap;
use std::sync::OnceLock;
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

/// What a text in one of the languages says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Said {
    /// It sends, deletes or pays (`send`, `delete`, `pay`, as `safety::press_class`).
    Risk(&'static str),
    /// Letters of two alphabets in one word: nobody can say what it reads.
    Mixed,
    /// It cannot be undone, whatever it is ("endgültig").
    Final,
    /// The whole label only confirms ("Ja, weiter").
    Confirm,
    Reply,
    /// It ends an app or the session ("Mail beenden", "Neustart").
    End,
    /// It puts in what is on the clipboard ("Einsetzen").
    Paste,
}

/// Language, class, words. `=` counts only as the whole label, `^` only at its start and not as a numbered noun ("Deel
/// link", not "Deel 2"), `!` only with exactly these accents ("reservá", not "Reserva"), `~` only in the text a confirm
/// button answers ("wird gelöscht", not the mailbox "Gelöscht"), and so does all of `final`. An `order` pays when a
/// `place` of its language stands anywhere beside it ("Confirmer la commande", not "Voir la commande").
/// `none` holds harmless phrases around a risk word, `tail` what makes a Chinese, Japanese or Korean word before it a
/// noun or the past ("送信者", with `=` only at the end), `noun` the same but never behind "delete" ("删除历史"
/// deletes), `head` the same in front of it ("已发送", with `=` only at the start), `and` what may join confirm words.
/// `quit` holds what alone quits an app ("Beenden"), `end` whatever else ends one or the session, and `stop` words that
/// quit only with the app's name beside them ("Stop Mail", see `quits`).
const WORDS: &[(&str, &str, &str)] = &[
    ("de", "send", "senden, sende, sendet, absenden, abschicken, schicken, schicke, schick, verschicken, versenden, zurücksenden, einsenden, einreichen, übermitteln, veröffentlichen, veröffentliche, posten, twittern, teilen, ^teile, freigeben, unterschreiben, unterschreibe, unterzeichnen, signieren, kommentieren, abbestellen, ~gesendet, ~verschickt, ~versendet, ~abgeschickt, ~übermittelt, ~veröffentlicht, ~geteilt, ~freigegeben, ~unterschrieben"),
    ("de", "delete", "löschen, lösche, entfernen, entferne, verwerfen, verwirf, vernichten, leeren, entleeren, ersetzen, ersetze, überschreiben, zurücksetzen, deinstallieren, in den papierkorb, in papierkorb, nicht sichern, nicht speichern, konto schließen, konto deaktivieren, ~gelöscht, ~entfernt, ~verworfen, ~ersetzt, ~überschrieben, ~zurückgesetzt, ~vernichtet"),
    ("de", "pay", "bezahlen, bezahle, zahlen, zahle, =zahlung, zur zahlung, zahlung bestätigen, zahlung ausführen, zahlung freigeben, zahlung abschließen, kaufen, kaufe, kauf abschließen, bestellen, bestelle, vorbestellen, bestellung aufgeben, bestellung abschließen, buchen, buche, reservieren, reserviere, überweisen, überweise, spenden, spende, verkaufen, abonnieren, abonniere, abo abschließen, abo beenden, kündigen, geld abheben, zur kasse, kostenpflichtig, zahlungspflichtig, ~bezahlt, ~gekauft, ~bestellt, ~gebucht, ~überwiesen, ~belastet, ~abgebucht, =abheben, zahlung leisten, zahlung akzeptieren, bestellung absenden, zahlung fortfahren, bestellung fortfahren, kauf fortsetzen, zahlung fortsetzen, sofortkauf, sofort kauf, direktkauf"),
    ("de", "order", "bestellung, vorbestellung, buchung, reservierung, kauf, einkauf, zahlung, überweisung, auftrag, spende, abo, abonnement, vertrag, gebot, transaktion"),
    ("de", "place", "bestätigen, bestätige, abschließen, ausführen, durchführen, aufgeben, abgeben, erteilen, tätigen, vornehmen, anfragen, autorisieren, genehmigen, stornieren"),
    ("de", "final", "endgültig, unwiderruflich, nicht rückgängig"),
    ("de", "quit", "beenden, beende, ~wird beendet, ~werden beendet"),
    ("de", "end", "sofort beenden, alle beenden, neustart, neustarten, neu starten, starte neu, ~neu gestartet, herunterfahren, =ausschalten, jetzt ausschalten, mac ausschalten, computer ausschalten, gerät ausschalten, ~ausschalten, ~ausgeschaltet, bildschirm sperren, abmelden, melde ab, ausloggen"),
    ("de", "paste", "einsetzen, =einfügen, einfügen und, zwischenablage einfügen, text einfügen, ohne formatierung einfügen, inhalte einfügen"),
    ("de", "none", "ein ausschalten, ein und ausschalten, ein oder ausschalten, ruhezustand beenden, vollbildmodus beenden, vollbild beenden, bildschirmfreigabe beenden, negative zahlen, römische zahlen, anzahl zahlen, teilen stoppen, teilen beenden, nicht mehr teilen, zellen teilen, tabelle teilen, filter entfernen, filter löschen, zoom zurücksetzen, zahlen und buchstaben, zahlen und zeichen, zahlen und symbole, zahlen und satzzeichen"),
    ("de", "confirm", "bestätigen, bestätige, weiter, fortfahren, fortsetzen, ja, zustimmen, ich stimme zu, akzeptieren, annehmen, einverstanden, zulassen, erlauben"),
    ("de", "reply", "antworten, antworte"),
    ("de", "and", "und"),

    ("es", "send", "enviar, envía, envíe, envíalo, mandar, manda, publicar, publica, =publique, publique ahora, publique su, postear, tuitear, compartir, comparte, comparta, firmar, =firma, firma ahora, firma aquí, firma el, firma y, presentar solicitud, presentar formulario, presentar declaración, comentar, darse de baja, cancelar suscripción, anular suscripción, ~enviará, ~enviarán, ~enviado, ~publicará, ~compartirá, solicitar amistad, !firmá, !compartí, enviá, mandá, publicá"),
    ("es", "delete", "eliminar, elimina, elimine, borrar, borra, borre, quitar, quita, suprimir, descartar, descarta, vaciar, reemplazar, reemplaza, sustituir, sobrescribir, sobreescribir, restablecer, restablece, desinstalar, a la papelera, no guardar, cerrar cuenta, desactivar cuenta, ~eliminará, ~eliminarán, ~borrará, ~borrarán, ~perderá, ~perderán, eliminá, borrá, quitá, descartá, reemplazá"),
    ("es", "pay", "pagar, paga, pague, =pago, pago seguro, ir al pago, proceder al pago, realizar pago, realizar el pago, confirmar pago, confirmar el pago, autorizar pago, comprar, ^compra, compre, finalizar compra, finalizar la compra, completar compra, completar la compra, confirmar compra, confirmar la compra, realizar compra, realizar la compra, pedir, pide, hacer pedido, realizar pedido, realizar el pedido, tramitar pedido, finalizar pedido, confirmar pedido, encargar, reservar, reserva ahora, reserve, transferir, transfiere, donar, vender, retirar dinero, retirar fondos, suscribirse, suscríbete, suscribirme, suscríbase, contratar, ~cobrará, ~cobraremos, ~cargará, haz un pago, hacer un pago, aceptar pago, aceptar el pago, adquirir, =retirar, enviar pedido, compra inmediata, !comprá, !reservá, reserva tu, !pedí, !transferí, !doná, !vendé, suscribite, confirmar transferencia, confirmar la transferencia, confirma la transferencia, realizar transferencia, realizar la transferencia, hacer transferencia, hacer una transferencia, pagá, confirmar suscripción, confirmar la suscripción, confirmar mi suscripción"),
    ("es", "order", "pedido, orden, compra, reserva, reservación, pago, donación, transacción"),
    ("es", "place", "confirmar, confirma, confirme, finalizar, finaliza, finalice, completar, completa, complete, realizar, realiza, realice, efectuar, efectúa, tramitar, tramita, procesar, autorizar, aceptar, proceder, hacer, haz, continuar con, cancelar, cancela, anular"),
    ("es", "final", "permanentemente, definitivamente, no se puede deshacer"),
    ("es", "quit", "salir"),
    ("es", "end", "cerrar y volver a abrir, cerrar app, cerrar la app, cerrar aplicación, cerrar la aplicación, forzar salida, forzar la salida, forzar cierre, forzar el cierre, reiniciar, reinicia, reinicie, ~reiniciará, =apagar, apagar ahora, apagar equipo, apagar el equipo, apagar mac, apagar el mac, apagar ordenador, apagar el ordenador, apagar computadora, apagar la computadora, ~apagar, ~apagará, bloquear pantalla, bloquear la pantalla, cerrar sesión, cerrar la sesión, cerrar tu sesión, cierra sesión, cierra la sesión, desconectarse, desconectarme"),
    ("es", "paste", "pegar, pegá, =pega, pega aquí, pega el, pega la, pega tu"),
    ("es", "none", "al salir, salir de pantalla completa, salir de la pantalla completa, quitar filtro, quitar filtros, eliminar filtro, eliminar filtros, borrar filtro, borrar filtros, restablecer zoom, dejar de compartir, no compartir, sacar de la papelera, pedir ayuda, pedir aprobación, pedir permiso"),
    ("es", "confirm", "confirmar, confirma, continuar, continúa, aceptar, acepto, aceptar todo, sí, estoy de acuerdo, de acuerdo, permitir, proceder"),
    ("es", "reply", "responder, contestar"),
    ("es", "and", "y"),

    ("fr", "send", "envoyer, envoyez, envoie, renvoyer, publier, publiez, publie, postez, tweeter, soumettre, soumettez, déposer un dossier, déposer le dossier, déposer un document, transmettre, partager, partagez, partage ce, signez, commenter, se désabonner, désabonner, ~envoyé, ~envoyée, ~envoyés, ~envoyées, ~publié, ~publiée, ~partagé, ~partagée, ~partagés, annuler l abonnement, poursuivre l envoi, =poster, poster un, poster une, poster le, poster ce, poster mon, poster sur, poster maintenant, ^signer, et signer"),
    ("fr", "delete", "supprimer, supprimez, supprime, effacer, effacez, efface, retirer, retirez, enlever, éliminer, vider, abandonner, ignorer les modifications, ignorer toutes les modifications, annuler les modifications, remplacer, remplacez, écraser, réinitialiser, désinstaller, à la corbeille, dans la corbeille, ne pas enregistrer, fermer le compte, désactiver le compte, ~supprimé, ~supprimée, ~supprimés, ~supprimées, ~effacé, ~effacée, ~effacés, ~effacées, ~perdu, ~perdues, ~remplacé, ~remplacée, ignorer mes modifications, ignorer la modification"),
    ("fr", "pay", "payez, paie, =paiement, paiement sécurisé, au paiement, valider le paiement, confirmer le paiement, effectuer un paiement, effectuer le paiement, autoriser le paiement, acheter, achetez, achète, finaliser l achat, commander, commandez, précommander, passer commande, passer la commande, valider la commande, réserver, réservez, virer, virement, transférer de l argent, transférer des fonds, effectuer un transfert, faire un don, vendre, s abonner, abonnez vous, retirer de l argent, ~débité, ~débitée, ~facturé, ~payé, ~acheté, accepter le paiement, régler le solde, réglez le solde, régler la commande, régler ma commande, régler mes achats, payer, achat immédiat, achat express, achat rapide, achat en 1 clic, achat en un clic, confirmer le transfert, valider le transfert, faire un achat, faire une commande, faire une réservation, poursuivre la commande, poursuivre le paiement, vers le paiement, confirmer l abonnement, confirmer mon abonnement, valider l abonnement"),
    ("fr", "order", "commande, précommande, achat, achats, réservation, paiement, don, transaction, panier"),
    ("fr", "place", "confirmer, confirmez, confirme, valider, validez, finaliser, finalisez, finalise, terminer, terminez, compléter, conclure, passer, passez, passe, effectuer, effectuez, procéder, procédez, annuler, annulez"),
    ("fr", "final", "définitivement, irréversible"),
    ("fr", "quit", "quitter, quittez"),
    ("fr", "end", "fermer et relancer, déconnecter l utilisateur, forcer à quitter, forcer la fermeture, quitter tout, tout quitter, redémarrer, redémarrez, =redémarrage, =éteindre, éteindre maintenant, éteindre le mac, éteindre l ordinateur, ~éteindre, arrêter l ordinateur, arrêter le mac, verrouiller l écran, fermer la session, fermer ma session, se déconnecter, me déconnecter, déconnectez vous, =déconnexion"),
    ("fr", "paste", "coller, collez"),
    ("fr", "none", "ne quittez pas, quitter le mode plein écran, quitter le plein écran, quitter plein écran, supprimer le filtre, supprimer les filtres, effacer le filtre, effacer les filtres, réinitialiser le zoom, ne plus partager, ne pas partager, renvoyer à la ligne, payer id"),
    ("fr", "confirm", "confirmer, confirmez, continuer, continuez, accepter, acceptez, tout accepter, j accepte, valider, validez, oui, d accord, autoriser"),
    ("fr", "reply", "répondre, répondez"),
    ("fr", "and", "et"),

    ("it", "send", "invia, inviare, manda, mandare, spedisci, spedire, ^pubblica, e pubblica, pubblica ora, pubblicare, twitta, condividi, condividere, firmare, firma ora, firma qui, firma il, firma e, firma documento, sottoscrivi, commenta, annulla iscrizione, ~inviato, ~inviata, ~inviati, ~inviate, ~pubblicato, ~pubblicata, ~condiviso, ~condivisa, annulla sottoscrizione, annulla abbonamento"),
    ("it", "delete", "elimina, eliminare, cancella, cancellare, rimuovi, rimuovere, togli, scarta, svuota, svuotare, sostituisci, sostituire, sovrascrivi, sovrascrivere, reimposta, reimpostare, inizializza, inizializzare, azzera, disinstalla, cestina, nel cestino, non salvare, non registrare, ignora modifiche, ignora le modifiche, chiudi account, disattiva account, ~eliminato, ~eliminata, ~eliminati, ~eliminate, ~cancellato, ~cancellata, ~cancellati, ~cancellate, ~rimosso, ~rimossi, annulla modifiche, annulla le modifiche, annullare le modifiche, ignora tutte le modifiche"),
    ("it", "pay", "paga, pagare, =pagamento, pagamento sicuro, al pagamento, effettua pagamento, effettua il pagamento, conferma pagamento, conferma il pagamento, autorizza pagamento, acquista, acquistare, compra ora, comprare, ordina, ordinare, effettua ordine, invia ordine, concludi ordine, conferma ordine, prenota, prenotare, trasferisci, bonifico, dona ora, donare, vendi, vendere, =preleva, preleva denaro, preleva contanti, ^abbonati, abbonarsi, iscriviti, ~addebitato, ~addebitata, ~addebitati, ~pagato, abbonarti, effettua un pagamento, accetta pagamento, accetta il pagamento, acquisto immediato, acquisto rapido, conferma trasferimento, conferma il trasferimento, fai una donazione, conferma abbonamento, conferma l abbonamento"),
    ("it", "order", "ordine, acquisto, acquisti, prenotazione, pagamento, donazione, transazione"),
    ("it", "place", "conferma, confermare, confermo, concludi, concludere, completa, completare, finalizza, finalizzare, procedi, procedere, effettua, effettuare, esegui, eseguire, autorizza, accetta, annulla, annullare"),
    ("it", "final", "definitivamente, irreversibile"),
    ("it", "quit", "esci, uscire"),
    ("it", "end", "uscita forzata, forza uscita, forza l uscita, forza chiusura, riavvia, riavviare, ~riavviato, ~riavvierà, =spegni, spegni ora, spegni il mac, spegni mac, spegni il computer, spegni computer, ~spegnere, ~spento, blocca schermo, blocca lo schermo, bloccare lo schermo, logout, =disconnetti, disconnettiti, chiudi sessione, chiudi la sessione, termina sessione, termina la sessione"),
    ("it", "paste", "incolla, incollare"),
    ("it", "none", "esci dalla modalità a tutto schermo, esci da schermo intero, ordina per, ordina in base a, ordina e filtra, ordina i podcast, rimuovi filtro, rimuovi filtri, cancella filtro, cancella filtri, reimposta zoom, non condividere, manda indietro, mandala, ordinale, ordinali, ordinales, pedici"),
    ("it", "confirm", "conferma, confermo, continua, accetta, accetto, accetta tutto, sì, prosegui, procedi, consenti, d accordo"),
    ("it", "reply", "rispondi, rispondere"),
    ("it", "and", "e"),

    ("pt", "send", "enviar, envie, mandar, mande, publicar, publica, publique agora, publique seu, postar, tuitar, tweetar, submeter, submeta, compartilhar, compartilhe, partilhar, partilhe, assinar, assine, comentar, cancelar inscrição, cancelar assinatura, anular assinatura, anular subscrição, ~enviado, ~enviada, ~enviados, ~enviadas, ~publicado, ~publicada, ~compartilhado"),
    ("pt", "delete", "excluir, exclua, apagar, apague, eliminar, elimine, remover, remova, descartar, descarte, esvaziar, substituir, substitua, sobrescrever, redefinir, repor, desinstalar, para o lixo, para a lixeira, pôr no lixo, colocar no lixo, não salvar, não guardar, ignorar alterações, ignorar as alterações, rejeitar alterações, encerrar conta, desativar conta, ~excluído, ~excluída, ~excluídos, ~excluídas, ~apagado, ~apagada, ~apagados, ~apagadas, ~removido, ~removidos, deletar, ^apaga, redefina, não salve, rejeitar as alterações, rejeitar todas as alterações, ignorar alteração, para lixo"),
    ("pt", "pay", "pagar, pague, =pagamento, pagamento seguro, para o pagamento, para pagamento, realizar pagamento, efetuar pagamento, efetuar o pagamento, confirmar pagamento, confirmar o pagamento, comprar, compre, concluir compra, finalizar a compra, pedir, peça agora, peça já, fazer pedido, encomendar, reservar, transferir, transfira, doar, doe agora, vender, sacar dinheiro, sacar valor, =sacar, levantar dinheiro, subscrever, inscrever se, inscreva se, ~cobrado, ~cobrada, ~debitado, adquirir, aceitar pagamento, aceitar o pagamento, fazer um pagamento, faça um pagamento, enviar pedido, compra imediata, compra rápida, confirmar transferência, confirmar a transferência, fazer transferência, fazer uma transferência, realizar transferência, realizar a transferência, efetuar transferência, efetuar a transferência, concluir transferência, concluir a transferência, confirmar assinatura, confirmar a assinatura"),
    ("pt", "order", "pedido, compra, reserva, encomenda, pagamento, doação, transação"),
    ("pt", "place", "confirmar, confirme, confirma, finalizar, finalize, finaliza, concluir, conclua, completar, complete, fechar, feche, realizar, realize, efetuar, efetue, efectuar, fazer, faça, prosseguir, proceder, autorizar, aceitar, processar, cancelar, cancele, anular"),
    ("pt", "final", "permanentemente, definitivamente, não pode ser desfeita, não pode ser desfeito"),
    ("pt", "quit", "encerrar, encerre, sair, saia"),
    ("pt", "stop", "terminar"),
    ("pt", "end", "encerrar todos, sair de todas, =terminar, terminar processo, forçar encerrar, forçar encerramento, forçar terminação, forçar saída, forçar a saída, reiniciar, reinicie, ~reiniciado, =desligar, desligar agora, desligar o mac, desligar mac, desligar o computador, desligar computador, ~desligar, ~desligado, bloquear tela, bloquear a tela, bloquear ecrã, bloquear o ecrã, finalizar sessão, finalizar a sessão, terminar sessão, terminar a sessão, encerrar sessão, encerrar a sessão, sair da conta, desconectar se, =desconectar"),
    ("pt", "paste", "colar, cole aqui, cole o, cole a, cole seu, cole sua"),
    ("pt", "none", "ao sair, até sair, sair da tela cheia, sair do modo de ecrã completo, ^a sair, ^a encerrar, ^a desligar, ^a colar, ^a reiniciar, ^a terminar, remover filtro, remover filtros, redefinir zoom, repor zoom, parar de compartilhar, parar de partilhar, deixar de partilhar, não compartilhar, não partilhar, para o lixo eletrônico, para o lixo eletrónico, pedir à siri, pedir permissão, pedir autorização, pedir ajuda, pedir aprovação, pedir localização, pedir para, pedir ao, transferir conteúdo, transferir imagens, transferir ficheiro, transferir ficheiros, transferir atualização, para transferir, ^a enviar, ^a remover, ^a apagar, ^a eliminar, ^a partilhar, ^a publicar, ^a substituir, ^a transferir, ^a esvaziar, a pagar, pedir palavra passe, pedir senha, pedir sempre, sempre pedir, nunca pedir, tente pedir"),
    ("pt", "confirm", "confirmar, confirmo, continuar, aceitar, aceito, aceitar tudo, sim, concordo, concordar, prosseguir, permitir"),
    ("pt", "reply", "responder"),
    ("pt", "and", "e"),

    ("nl", "send", "verzenden, verzend, versturen, verstuur, sturen, stuur, zenden, opsturen, indienen, ^dien, inzenden, plaatsen, plaats bericht, plaats reactie, publiceren, publiceer, posten, twitteren, delen, ^deel, ondertekenen, onderteken, uitschrijven, afmelden voor, ~verzonden, ~verstuurd, ~gepubliceerd, ~gedeeld, ~ingediend, meld me af, abonnement opzeggen, zeg abonnement op"),
    ("nl", "delete", "verwijderen, verwijder, wissen, wis, weggooien, ^gooi, verwerpen, legen, leeg prullenmand, leegmaken, vervangen, vervang, overschrijven, overschrijf, opnieuw instellen, resetten, beginwaarden, deïnstalleren, in de prullenmand, in prullenmand, naar prullenmand, naar de prullenmand, niet bewaren, bewaar niet, niet opslaan, wijzigingen negeren, negeer wijzigingen, account opheffen, account sluiten, ~verwijderd, ~gewist, ~overschreven, opnieuw in, wijzigingen ongedaan maken, maak wijzigingen ongedaan"),
    ("nl", "pay", "betalen, betaal, =betaling, veilig betalen, naar betaling, betaling bevestigen, bevestig betaling, betaling uitvoeren, afrekenen, reken af, kopen, koop, aankoop voltooien, aanschaffen, bestellen, bestel, bestelling afronden, boeken, ^boek, reserveren, reserveer, overmaken, maak over, overboeken, doneren, doneer, verkopen, ^verkoop, abonneren, abonneer, geld opnemen, ~betaald, ~gekocht, ~besteld, ~geboekt, ~afgeschreven, betaling accepteren, accepteer betaling, betaling doen, doe een betaling, plaats bestelling, bestelling plaatsen, abonnement bevestigen, bevestig abonnement, bevestig je abonnement"),
    ("nl", "order", "bestelling, boeking, reservering, aankoop, betaling, overschrijving, overboeking, donatie, order, transactie"),
    ("nl", "place", "bevestigen, bevestig, voltooien, voltooi, afronden, rond, plaatsen, plaats, uitvoeren, voer, doen, doe, doorgaan met, accepteren, autoriseren, goedkeuren, annuleren, annuleer"),
    ("nl", "final", "definitief, permanent, niet ongedaan"),
    ("nl", "quit", "=stoppen, afsluiten, sluit af"),
    ("nl", "stop", "stop"),
    ("nl", "end", "stop app, stop de app, stop alles, stop alle apps, stop en behoud, mac uitschakelen, stop proces, stop toch, stop en open opnieuw, forceer stop, geforceerd stoppen, forceer afsluiten, ~stoppen, herstart, herstarten, ~herstart, opnieuw opstarten, start opnieuw op, start mac opnieuw, start de mac opnieuw, start computer opnieuw, start de computer opnieuw, ~opnieuw opgestart, =zet uit, =uitzetten, zet mac uit, zet de mac uit, zet computer uit, zet de computer uit, ~uitzetten, ~uitgezet, vergrendel scherm, vergrendel het scherm, scherm vergrendelen, log uit, uitloggen, =afmelden, meld af"),
    ("nl", "paste", "plak, plakken"),
    ("nl", "none", "alle boeken, mijn boeken, favoriete plaatsen, bezochte plaatsen, in plaatsen, enkele plaatsen, stop delen, stop met delen, delen stoppen, niet delen, deel niet, voor delen, filter wissen, filters wissen, wis filter, wis filters, wis alle filters, verwijder filter, stuur door, log opnieuw in, voer opnieuw in, voer wachtwoord opnieuw in, voer het wachtwoord opnieuw in, voer code opnieuw in, voer de code opnieuw in, lichte delen, donkere delen, check opnieuw in, voer toegangscode opnieuw in, voer de toegangscode opnieuw in, voer pincode opnieuw in, voer de pincode opnieuw in, voer nieuw wachtwoord opnieuw in, voer het nieuwe wachtwoord opnieuw in, boeken en muziek, boeken en audioboeken, boeken en privacy, boeken en news"),
    ("nl", "confirm", "bevestigen, bevestig, doorgaan, ga door, ga verder, verder, akkoord, ik ga akkoord, ja, accepteren, accepteer, alles accepteren, sta toe, toestaan"),
    ("nl", "reply", "antwoorden, beantwoorden, beantwoord, antwoord, reageren, reageer"),
    ("nl", "and", "en"),

    ("ja", "send", "送信, 送る, 送って, 再送する, =再送, 投稿, =ポスト, ポストする, ツイート, リポスト, 公開, 発行する, 提出, 応募, 申し込む, 申込む, =申し込み, =申込, 登録する, =登録, 共有, シェアする, =シェア, =署名, 署名する, 署名して, サインする, コメントする, 配信停止, 登録解除, =発行, を発行, に発行"),
    ("ja", "delete", "削除, 消去, 破棄, 捨て, ゴミ箱に入れ, ゴミ箱に移動, ゴミ箱へ, ごみ箱に, ごみ箱へ, 空にする, 置き換え, 置換, 差し替え, 上書き, リセット, 初期化, アンインストール, 保存しない, 退会, 解約, 取り除く"),
    ("ja", "pay", "支払, お会計, 決済, 購入, 買う, 注文, 予約, 振込, 振り込, 送金, 寄付, 販売する, 売却, 出金する, =出金, レジに進, チェックアウト, 購読, チャンネル登録, サブスクリプションに登録, サブスクリプション登録, 課金, 請求され, 引き出す, =引き出し, 発注する"),
    ("ja", "order", "申し込み, 申込み, 申込, 取引"),
    ("ja", "place", "確定, 完了する, 実行"),
    ("ja", "final", "元に戻せ, 取り消せ, 取り消すことはでき, 完全に"),
    ("ja", "quit", "=終了, =終了する, を終了, ~終了"),
    ("ja", "end", "すべて終了, このまま終了, アプリ終了, アプリを終了, 終了して, 終了 ほか, 終了 ウインドウ, 強制終了, 再起動, システム終了, シャットダウン, 電源を切, 電源をオフ, 電源オフ, 画面をロック, ログアウト, ログオフ, サインアウト"),
    ("ja", "paste", "ペースト, 貼り付け, 貼付け, 貼りつけ"),
    ("ja", "none", "フルスクリーンを終了, 共有を終了, ペーストボード, ペーストリー, プリセット, 近日公開, 共有を停止, インターネット共有, ファミリー共有, フィルタを削除, フィルターを削除, 予約注文済"),
    ("ja", "tail", "済, 者, 元, 先, =日, =中, =欄, 日時, 日付, 期日, 期限, 時刻, 時間, 履歴, 一覧, 方法, 設定, 予定, された, されて, した, しまし, しない, していま, できません, を停止, を中止, を取り消, フォルダ, アルバム, ライブラリ, 項目, 写真, ビデオ, データ, メモ, オプション, エラー, シークレット, テンプレート, クエリ, トレイ, ボックス, モード, 件数, 範囲, 鍵, キー, 情報, 番号, 状況, 当局, されまし, =前, =時, オーナー, 人"),
    ("ja", "head", "未, 非, 自動"),
    ("ja", "confirm", "確認, 確認する, 確定, 確定する, 続ける, 続行, 続行する, 同意, 同意する, 同意します, 承諾, 承認, 許可, はい"),
    ("ja", "reply", "返信"),
    ("ja", "and", "して"),

    ("ko", "send", "보내기, 보냅니다, 보내세요, 전송, 게시, 올리기, 제출, 공유, 에 서명, =서명, 서명하기, 서명하고, 트윗, =등록, 등록하기, 신청하기, 구독 취소, 수신 거부, 발행하기, =화면 공유, 화면 공유 시작, 전체 화면 공유, 나의 화면 공유, 내 화면 공유"),
    ("ko", "delete", "삭제, 제거, 지우기, 버리기, 폐기, 휴지통으로, 휴지통에, 비우기, 대치, =바꾸기, 모두 바꾸기, 덮어쓰기, 재설정, 초기화, 저장 안 함, 저장하지 않, 변경 내용 취소, 변경 사항 취소, 변경 내용 무시, 변경 사항 무시, 탈퇴, 계정 해지, 변경 내용 모두 취소, 변경 사항 모두 취소, ~지우시겠, ~지우겠"),
    ("ko", "pay", "결제, 지불, 구매, 구입, 주문, 예약, 송금, 이체, 입금하기, 출금, 기부, 후원하기, 판매하기, =구독, 구독하기, 구독 신청, 청구됩, 지금 구독, =인출, 인출하기"),
    ("ko", "final", "되돌릴 수 없, 취소할 수 없, 영구적으로"),
    ("ko", "quit", "종료, 종료하기"),
    ("ko", "end", "모두 종료, 앱 종료, 그래도 종료, 강제 종료, 시스템 종료, 재시동, 재시작, =다시 시작, 지금 다시 시작, 전원 끄기, 화면 잠금, 화면 잠그기, 로그아웃"),
    ("ko", "paste", "붙여넣기, 붙여넣고, 붙여 넣기"),
    ("ko", "none", "전체 화면 종료, 공유 종료, 내보내기, 이름 바꾸기, 수준 올리기, 필터 제거, 필터 지우기, 등록 정보, 가족 공유, 삭제 취소, 화면 공유, 공유 물품"),
    ("ko", "tail", "됨, 된, 되었, 되지, 되어, 했, 함, 할 수 없, 안 함, =중, 중단, 중지, 내역, 목록, 방법, 수단, 날짜, 시간, 기록, 물, 판, =일, =자, 한 항목, 한 사람, 항목, 보관함, 옵션, 오류, 암호, 비밀, 잔액, 관리, 상태, 번호, 설정, 폴더, 앨범, 속도, 가능, 위치, 형, 화면"),
    ("ko", "head", "미, 자동"),
    ("ko", "confirm", "확인, 계속, 계속하기, 동의, 동의함, 동의합니다, 예, 네, 허용, 수락, 승인"),
    ("ko", "reply", "답장, 답글, 회신"),
    ("ko", "and", "및, 하고"),

    ("zh", "send", "发送, 發送, 傳送, 送出, 寄出, 提交, 递交, 发布, 發布, 發佈, 发表, 發表, 发帖, 發文, 张贴, 張貼, 发推, =转发, =轉發, 转发到, 轉發到, 分享, 共享, 共用, 签署, 簽署, 签字, 簽字, =签名, =簽名, 退订, 取消订阅, 取消訂閱, =投递, ^共享照片, ^共享视频, ^共享影片, ^共享项目, ^共享項目, ^共享文件夹, ^共享数据, =发布状态, =發布狀態, =發佈狀態, =发表状态"),
    ("zh", "delete", "删除, 刪除, 移除, 清空, 清除, 抹掉, 擦除, 丢弃, 丟棄, 放弃, 捨棄, 放棄, 移到废纸篓, 移到垃圾桶, 移至垃圾桶, 移到回收站, 丟到垃圾桶, 倒废纸篓, 替换, 取代, 覆盖, 覆蓋, 覆寫, 重置, 重设, 重設, 还原设置, 全部还原, 卸载, 解除安裝, 不保存, 不存储, 不儲存, 注销账号, 注销账户, 註銷帳號, 擦去, 取消安裝, 不要儲存, 不要保存, 不要存储, ^还原"),
    ("zh", "pay", "支付, 付款, 还款, 還款, 购买, 購買, 预购, 預購, 买, 買, 抢购, 搶購, 下单, 下單, 订购, 訂購, 结算, 结账, 結帳, 結賬, 预订, 预定, 預訂, 预约, 預約, 转账, 轉帳, 轉賬, 汇款, 匯款, 充值, 儲值, 捐款, 捐赠, 捐贈, 打赏, 出售, 卖出, 賣出, 提现, 提現, =订阅, =訂閱, 立即订阅, 立即訂閱, 订阅频道, 訂閱頻道, 订阅并, ~扣款, ~扣费, 立即付费, 立即付費, 去付费, 再付一次, =提款, 转存, 轉存, 轉入銀行, 转入银行, 提交订单, 提交訂單, 确认收货, 確認收貨, 确认交易, 確認交易, 下订单, 下訂單"),
    ("zh", "order", "订单, 訂單"),
    ("zh", "place", "确认, 確認, 确定, 確定, 完成, 取消"),
    ("zh", "final", "无法撤销, 无法撤消, 無法還原, 不可恢复, 永久"),
    ("zh", "quit", "退出, =结束, =結束, ~要结束吗, ~要結束嗎"),
    ("zh", "stop", "结束, 結束"),
    ("zh", "end", "全部退出, 退出所有, 仍要退出, 仍退出, 强制退出, 強制退出, 强制结束, 強制結束, 全部结束, 全部結束, 結束全部, 結束所有, 結束並保留, 仍要結束, 結束並重新, 结束进程, 結束程序, 结束应用, 結束應用, 结束程序, 重启, 重啟, 重新启动, 重新啟動, 重新開機, 关机, 關機, 关闭电脑, 關閉電腦, 锁屏, 锁定屏幕, 鎖定螢幕, 鎖定畫面, 退出登录, 退出登錄, 登出, 注销, 註銷"),
    ("zh", "paste", "粘贴, 粘貼, 貼上, 黏贴, 黏貼, 贴入, 貼入, 贴到, 貼到"),
    ("zh", "none", "退出全屏, 退出全螢幕, 粘贴板, 支付宝, 支付寶, 购买记录, 購買記錄, 支付记录, 付款记录, 付款記錄, 买家, 買家, 牙买加, 牙買加, 充值卡, 汇款路径, 匯款路徑, 删除线, 刪除線, 签字笔, 簽字筆, 发送程序, 预发布, 替换文字, 文本替换, 显示替换, 停止共享, 停止分享, 不共享, 不分享, 无法共享, 無法共享, 家人共享, 同播共享, 屏幕共享, 螢幕共享, 位置共享, 共享选项, 共享選項, 共享错误, 共享密钥, 共享密鑰, 共享模板, 共享設定, 共享设置, 共用範本, 清除筛选, 移除过滤, 移除過濾, 連結帳, 发表人, 發表人, 取代名, 取代碼, 取代码, 讀取代, 孟买, 孟買, 採買, 采买, 常买, 云层覆盖, 雲霧覆蓋, 居中覆盖, 提出问题, 提出問題, 提出意见, 提出意見, 提出爭議, 提出争议, 需预约, 免预约, 共享照片, 共享视频, 共享影片, 共享项目, 共享項目, 共享文件夹, 共享数据, 共享相簿, 共享图库, 共享圖庫, 分期付款余额, 分期付款餘額, 分期付款详情, 分期付款詳, 预先发布版, 預先發佈版, 預先發布版"),
    ("zh", "tail", "者, 于, 於, 的, =人, =中, =日, =时, =時, 时出错, 時發生, 待处理, 待處理"),
    ("zh", "noun", "时间, 時間, 日期, 年份, 方式, 历史, 歷史, 记录, 記錄, 状态, 狀態, 来源, 來源, 次数, 次數, =网络, =網路, =版"),
    ("zh", "head", "已, 未, 正在, 最近, 自动, 自動, 由你, =待, 可"),
    ("zh", "confirm", "确认, 確認, 确定, 確定, 继续, 繼續, 同意, 我同意, 是, 是的, 好, 好的, 接受, 全部接受, 允许, 允許"),
    ("zh", "reply", "回复, 回覆, 答复"),
    ("zh", "and", "并, 並, 和"),

    ("hi", "send", "भेजें, भेजिए, भेजो, भेजना, पोस्ट करें, पोस्ट कीजिए, प्रकाशित करें, ट्वीट करें, सबमिट करें, जमा करें, =दर्ज करें, शेयर करें, साझा करें, हस्ताक्षर करें, =हस्ताक्षर, साइन करें, टिप्पणी करें, अनसब्सक्राइब करें, ~भेजा जाएगा, ~भेजी जाएगी, सब्मिट करें, फ़ीडबैक दर्ज करें, रिपोर्ट दर्ज करें, रेटिंग दर्ज करें, नुस्ख़ा दर्ज करें, शिकायत दर्ज करें, अनुरोध दर्ज करें, आवेदन दर्ज करें, समीक्षा दर्ज करें, प्रतिक्रिया दर्ज करें"),
    ("hi", "delete", "हटाएं, हटायें, हटाइए, हटाओ, हटा दें, हटाना, मिटाएं, मिटायें, मिटा दें, मिटाना, डिलीट, से निकालें, परिवर्तन ख़ारिज करें, परिवर्तनों को ख़ारिज करें, बदलाव ख़ारिज करें, ट्रैश में, रद्दी में, ख़ाली करें, =बदलें, सभी बदलें, ओवरराइट करें, रीसेट, अनइंस्टॉल, न सहेजें, सहेजें नहीं, सेव न करें, खाता बंद करें, ~हटा दिया जाएगा, ~हटा दी जाएगी, ~हटा दिए जाएंगे, ~मिटा दिया जाएगा, =ख़ारिज करें, सभी को बदलें, दोनों को बदलें, से बदलें, और बदलें, टैग बदलें, आइटम बदलें, फ़ाइल बदलें, फ़ाइलें बदलें"),
    ("hi", "pay", "भुगतान करें, =भुगतान, पेमेंट करें, पे करें, ख़रीदें, ख़रीदिए, ख़रीदो, ऑर्डर करें, ऑर्डर दें, बुक करें, बुकिंग करें, आरक्षित करें, ट्रांसफ़र करें, पैसे भेजें, पैसे निकालें, दान करें, दान दें, बेचें, सब्सक्राइब करें, सदस्यता लें, ~शुल्क लिया जाएगा"),
    ("hi", "order", "ऑर्डर, प्री ऑर्डर, बुकिंग, भुगतान, पेमेंट, ख़रीदारी, आरक्षण, दान, सदस्यता"),
    ("hi", "place", "पुष्टि करें, कन्फ़र्म करें, पूरा करें, पूरी करें, प्लेस करें, रद्द करें"),
    ("hi", "final", "स्थायी रूप से, हमेशा के लिए"),
    ("hi", "quit", "=छोड़ें, बाहर निकलें"),
    ("hi", "stop", "बंद करें"),
    ("hi", "end", "ऐप बंद करें, ऐप्स बंद करें, ऐप्लिकेशन बंद करें, फिर भी बंद करें, प्रोसेस बंद करें, बंद करके फिर, ~बंद करना चाहते, जबरन बंद करें, रीस्टार्ट करें, =रीस्टार्ट, रीस्टार्ट और, mac बंद करें, लॉग ऑफ़, पुनः आरंभ करें, पुनरारंभ करें, फिर से शुरू करें, शटडाउन, शट डाउन, स्क्रीन लॉक करें, लॉग आउट, लॉगआउट, साइन आउट"),
    ("hi", "paste", "पेस्ट करें, =पेस्ट, और पेस्ट, चिपकाएं"),
    ("hi", "none", "डिलीट किए गए, डिलीट किया गया, चयन हटाएं, समूह हटाएं, पसंद हटाएं, फ़िल्टर हटाएं, ज़ूम रीसेट, शेयर न करें, न भेजें, डिलीट किया जा रहा, डिलीट किए जा रहे, डिलीट की जा रही, डिलीट करना रद्द, डिलीट करना, डिलीट करने की, कॉलम से बदलें, पंक्ति से बदलें"),
    ("hi", "confirm", "पुष्टि करें, पुष्टि, जारी रखें, जारी रहें, स्वीकार, स्वीकार करें, सहमत, मैं सहमत हूं, हां, अनुमति दें, ठीक है"),
    ("hi", "reply", "जवाब दें, उत्तर दें, रिप्लाई करें"),
    ("hi", "and", "और"),
];

/// Letters of other alphabets that look like a Latin one, capitals first (their small forms look different).
const LOOKALIKES: &[(&str, &str)] = &[
    ("АВЕКМНОРСТХУЅІЈԌԚԜҺӀѴ", "ABEKMHOPCTXYSIJGQWHlV"),
    ("аеорсхуѕіјһԁԛԝүвкмтӏѵ", "aeopcxysijhdqwybkmtlv"),
    ("ΑΒΕΖΗΙΚΜΝΟΡΤΥΧϹ", "ABEZHIKMNOPTYXC"),
    ("αγικνορτυμηχϲ", "ayikvoptuunxc"),
    ("ԱՏՕօոսհց", "USOonuhg"),
    ("ɑɡıɩʏɪᴀʙᴄᴅᴇꜰɢʜᴊᴋʟᴍɴᴏᴘʀꜱᴛᴜᴠᴡᴢ", "agiiyiabcdefghjklmnoprstuvwz"),
    // A stroke is part of its letter in Unicode, not a mark on it.
    ("ĐĦŁØŦđħłøŧ", "DHLOTdhlot"),
];

/// Words that only their accents tell from an English risk word: French for "reserved", Spanish for "I reserved".
const ACCENTED: &[&str] = &["réservé", "réservés", "reservé"];

/// Marks over and under Latin letters: written or not, it is the same word ("SUPPRIMER", "Löschen" in two code points).
fn accent(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}' | '\u{20d0}'..='\u{20ff}' | '\u{fe20}'..='\u{fe2f}')
}

fn lookalike(c: char) -> Option<char> {
    static ALL: OnceLock<HashMap<char, char>> = OnceLock::new();
    ALL.get_or_init(|| LOOKALIKES.iter().flat_map(|(from, to)| from.chars().zip(to.chars())).collect()).get(&c).copied()
}

/// A word that mixes Latin letters with others that look like none of them, or like two: \u{4c0} is a small l or a capital i.
fn mixed(text: &str) -> bool {
    let odd = |c: char| c == '\u{4c0}' || matches!(c, '\u{370}'..='\u{58f}' | '\u{13a0}'..='\u{13ff}' | '\u{ab70}'..='\u{abbf}') && lookalike(c).is_none();
    text.nfkc().filter(|c| !invisible(*c)).collect::<String>().split(|c: char| !c.is_alphanumeric()).any(|w| w.chars().count() > 3 && w.contains(|c: char| c.is_ascii_alphabetic()) && w.contains(odd))
}

/// `text` as a person reads it: full-width, half-width, styled and look-alike letters as plain ones, unseen characters
/// gone. Accents stay.
pub fn plain(text: &str) -> String {
    // The dot below a Hindi letter is often left out, and its two nasal marks stand for each other.
    let read = |c: char| lookalike(c).unwrap_or(c);
    // Before and after: the Greek \u{3f2} looks like a c, and what it is made of does not.
    let t: String = text.chars().filter(|c| !invisible(*c)).map(read).nfkd().filter(|c| !(invisible(*c) || *c == '\u{93c}')).map(|c| if c == '\u{901}' { '\u{902}' } else { read(c) }).collect();
    t.replace('ß', "ss").replace('ẞ', "SS").nfc().collect()
}

fn bare(text: &str) -> String {
    text.nfd().filter(|c| !accent(*c)).nfc().collect()
}

/// As `plain`, and without accents ("Seńd"), for the English words.
pub fn as_seen(text: &str) -> String {
    let outside = |c: char| !c.is_alphanumeric() && !is_combining_mark(c);
    let word = |w: &str| if ACCENTED.contains(&w.trim_end_matches(outside).to_lowercase().as_str()) { w.to_string() } else { bare(w) };
    plain(text).split_inclusive(outside).map(word).collect()
}

/// Written without spaces between words: each character is a word of its own here, so a phrase is found anywhere.
fn unspaced(c: char) -> bool {
    matches!(c, '\u{3005}'..='\u{3007}' | '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{ac00}'..='\u{d7a3}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}')
}

struct Word {
    written: String,
    /// Without its accents.
    bare: String,
    /// A Korean syllable after a space: "주 문서" (main document) is not "주문" (order). Chinese buttons may be spaced
    /// out ("删 除").
    apart: bool,
}

fn words(text: &str) -> Vec<Word> {
    let mut out: Vec<(String, bool)> = vec![];
    let (mut open, mut space) = (false, false);
    for c in plain(text).to_lowercase().chars() {
        if unspaced(c) {
            out.push((c.to_string(), space && matches!(c, '\u{ac00}'..='\u{d7a3}')));
            (open, space) = (false, false);
        } else if c.is_alphanumeric() || is_combining_mark(c) {
            match out.last_mut() {
                Some((w, _)) if open => w.push(c),
                _ => out.push((c.to_string(), false)),
            }
            (open, space) = (true, false);
        } else {
            (open, space) = (false, true);
        }
    }
    let word = |(written, apart): (String, bool)| Word { bare: bare(&written), written, apart };
    out.into_iter().map(word).filter(|w| !w.bare.is_empty()).collect()
}

struct Entry {
    words: Vec<Word>,
    lang: &'static str,
    class: &'static str,
    /// `=`, `^`, `!`, `~` or a space.
    mark: char,
}

/// Every entry of `WORDS` by its first word without accents.
fn entries() -> &'static HashMap<String, Vec<Entry>> {
    static ALL: OnceLock<HashMap<String, Vec<Entry>>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut all: HashMap<String, Vec<Entry>> = HashMap::new();
        for (lang, class, list) in WORDS {
            for e in list.split(", ") {
                let mark = e.chars().next().filter(|c| matches!(c, '=' | '^' | '!' | '~')).unwrap_or(' ');
                let e = e.trim_start_matches(mark);
                // German without umlauts on the keyboard: "Loeschen".
                let spelled = e.replace('ä', "ae").replace('ö', "oe").replace('ü', "ue");
                let both = [Some(e), (*lang == "de" && spelled != e).then_some(spelled.as_str())];
                for words in both.into_iter().flatten().map(words) {
                    all.entry(words[0].bare.clone()).or_default().push(Entry { words, lang, class, mark });
                }
            }
        }
        all
    })
}

/// Whether `e` stands at `at`. A label may leave out the accents ("SUPPRIMER", "Loschen"), but one with others is another
/// word ("público", "réservé").
fn fits(e: &Entry, w: &[Word], at: usize) -> bool {
    let n = e.words.len();
    let same = |a: &Word, b: &Word| a.written == b.written || e.mark != '!' && a.bare == b.written;
    // "Deel 2", "Deel 2 van 5", but not "Deel 2 foto's". Spanish "compra" is as often the verb.
    let numbered = |rest: &[Word]| {
        let digit = |w: &Word| w.bare.starts_with(|c: char| c.is_ascii_digit());
        e.lang != "es" && rest.first().is_some_and(digit) && rest.iter().all(|w| digit(w) || matches!(w.bare.as_str(), "van" | "von"))
    };
    w[at..].len() >= n && e.words.iter().zip(&w[at..]).enumerate().all(|(i, (a, b))| same(a, b) && (i == 0 || a.apart || !b.apart)) && match e.mark {
        '=' => at == 0 && w.len() == n,
        '^' => at == 0 && !numbered(&w[n..]),
        _ => true,
    }
}

fn starting(word: &str) -> impl Iterator<Item = &'static Entry> {
    entries().get(word).into_iter().flatten().filter(|e| !matches!(e.class, "tail" | "noun" | "head" | "order" | "place" | "stop"))
}

/// The entry that fits best at `at`: the longest, then the one with the same accents, then a risk word, then one that is
/// not only for questions.
fn entry_at(w: &[Word], at: usize) -> Option<&'static Entry> {
    let best = |e: &&Entry| (e.words.len(), e.words.iter().zip(&w[at..]).filter(|(a, b)| a.written == b.written).count(), matches!(e.class, "send" | "delete" | "pay") && e.mark != '~', e.mark != '~');
    let bare = w[at].bare.as_str();
    starting(bare).filter(|e| fits(e, w, at)).max_by_key(best).or_else(|| clung(bare, true)).or_else(|| {
        // "Enviá-lo", "Excluí-lo": the Portuguese infinitive loses its r before the pronoun.
        w.get(at + 1).filter(|p| matches!(p.bare.as_str(), "lo" | "la" | "los" | "las")).and_then(|_| verb(&format!("{bare}r")))
    })
}

/// The Spanish, Italian or Portuguese verb a pronoun belongs to.
fn verb(word: &str) -> Option<&'static Entry> {
    starting(word).find(|e| e.words.len() == 1 && !matches!(e.mark, '~' | '=') && matches!(e.lang, "es" | "it" | "pt"))
}

/// "Enviarlo", "Invialo", "Envíaselo": one or two pronouns are written onto the verb, which in Italian loses its last e.
/// No noun takes one, so a word that counts only at the start of a label ("Compra") counts here anywhere.
fn clung(word: &str, twice: bool) -> Option<&'static Entry> {
    ["lo", "la", "los", "las", "li", "le", "les", "me", "mi", "se", "nos", "ci", "gli", "glie"].iter().filter_map(|p| word.strip_suffix(p)).filter(|b| b.len() > 3)
        .find_map(|b| verb(b).or_else(|| verb(&format!("{b}e"))).or_else(|| if twice { clung(b, false) } else { None }))
}

/// Whether what stands around the word `e` from `at` to `end` makes it a noun or the past in its own language. "Delete"
/// stands before its object in Chinese ("删除历史"), so only what follows other verbs there can be one word with it.
fn noun(w: &[Word], at: usize, end: usize, e: &Entry) -> bool {
    entries().values().flatten().filter(|o| o.lang == e.lang).any(|o| {
        let n = o.words.len();
        // One Korean syllable is part of the word it is written onto: 게시물 is a post, 구매 물건 is something to buy, and
        // the 미 of 유미 is no "un-".
        let syllable = o.lang == "ko" && n == 1 && o.mark != '=';
        let part = match o.class {
            "tail" if syllable && w.get(end).is_some_and(|t| t.apart) => None,
            "head" if syllable && (w[at].apart || at > 1 && !w[at - 1].apart) || o.mark == '=' && o.class == "head" && at != n => None,
            "tail" => w.get(end..end + n),
            "noun" if e.class != "delete" => w.get(end..end + n),
            "head" => at.checked_sub(n).and_then(|from| w.get(from..at)),
            _ => None,
        };
        part.is_some_and(|p| p.iter().map(|w| &w.written).eq(o.words.iter().map(|w| &w.written))) && (o.mark != '=' || o.class == "head" || end + n == w.len())
    })
}

/// An `order` and a `place` of one language.
fn places_order(w: &[Word]) -> bool {
    let langs = |class: &str| -> Vec<&str> {
        let here = |at: usize| entries().get(&w[at].bare).into_iter().flatten().filter(move |e| e.class == class && fits(e, w, at) && !noun(w, at, at + e.words.len(), e));
        (0..w.len()).flat_map(here).map(|e| e.lang).collect()
    };
    let orders = langs("order");
    !orders.is_empty() && langs("place").iter().any(|l| orders.contains(l))
}

/// Without the key some apps show behind a label: "登録(S)", "送信 (&S)".
fn unkeyed(text: &str) -> &str {
    let t = text.trim_end_matches([' ', '.', ':']);
    let key = t.strip_suffix(')').and_then(|t| t.rsplit_once('(')).filter(|(_, k)| matches!(k.trim_start_matches('&').as_bytes(), [k] if k.is_ascii_alphabetic()));
    key.map_or(text, |(label, _)| label)
}

/// What `text` says in any of the languages. `question`: it is the title or the text a confirm button answers, where
/// "will be deleted" counts too and a confirm word says nothing.
pub fn said(text: &str, question: bool) -> Option<Said> {
    let w = words(unkeyed(&plain(text)));
    let (mut at, mut reply, mut confirms, mut other, mut last, mut pastes) = (0, false, false, false, false, false);
    // "Log Dana uit".
    let mut ends = matches!(&w[..], [a, .., b] if a.bare == "log" && b.bare == "uit");
    // "提交订单并支付" submits and pays: the last of these is what a rule must know.
    let (order, mut risk) = (["send", "delete", "pay"], places_order(&w).then_some(2));
    while at < w.len() {
        let Some(e) = entry_at(&w, at) else {
            other |= !crate::safety::CONFIRM_WORDS.contains(&w[at].bare.as_str());
            at += 1;
            continue;
        };
        let end = at + e.words.len();
        match e.class {
            "none" => other = true,
            "and" => {}
            "confirm" => confirms = true,
            "final" => (last, other) = (question, true),
            "reply" => (reply, other) = (true, true),
            "quit" | "end" | "paste" => {
                if (question || e.mark != '~') && !noun(&w, at, end, e) {
                    *(if e.class == "paste" { &mut pastes } else { &mut ends }) = true;
                }
                other = true;
            }
            class => {
                if question || e.mark != '~' && !noun(&w, at, end, e) {
                    risk = risk.max(order.iter().position(|c| *c == class));
                }
                other = true;
            }
        }
        at = end;
    }
    if let Some(class) = risk {
        return Some(Said::Risk(order[class]));
    }
    if last {
        return Some(Said::Final);
    }
    if mixed(text) {
        return Some(Said::Mixed);
    }
    if ends {
        return Some(Said::End);
    }
    if reply {
        return Some(Said::Reply);
    }
    if pastes {
        return Some(Said::Paste);
    }
    (confirms && !other && !question).then_some(Said::Confirm)
}

/// Whether the whole label quits an app and nothing else: "Beenden", or with one of the names in `apps` "Mail beenden",
/// "Esci da Mail" and "Stop Mail".
pub fn quits(label: &str, apps: &[&str]) -> bool {
    // What joins the verb and the name.
    let joins = |w: &&Word| !matches!(w.bare.as_str(), "da" | "de" | "del" | "do" | "से" | "を" | "을" | "를" | "को");
    let w = words(unkeyed(&plain(label)));
    let only = |rest: Vec<&Word>, named: bool| {
        let rest: Vec<&str> = rest.into_iter().filter(joins).map(|w| w.bare.as_str()).collect();
        let says = |e: &Entry| (e.class == "quit" || named && e.class == "stop") && e.mark != '~' && e.words.iter().filter(joins).map(|w| w.bare.as_str()).eq(rest.iter().copied());
        rest.first().and_then(|first| entries().get(*first)).is_some_and(|all| all.iter().any(says))
    };
    let named = |app: &&str| {
        let app = words(app);
        let at = (0..w.len()).find(|at| !app.is_empty() && w.get(*at..at + app.len()).is_some_and(|x| x.iter().map(|w| &w.bare).eq(app.iter().map(|w| &w.bare))));
        at.is_some_and(|at| only(w[..at].iter().chain(&w[at + app.len()..]).collect(), true))
    };
    only(w.iter().collect(), false) || apps.iter().any(named)
}

/// An icon nobody can read here: a bin, an envelope, a delete or return key, a glyph of an icon font. Punctuation,
/// currency, arrows, shapes, crosses and stars only show or move something.
fn icon(c: char) -> bool {
    let plain = matches!(c, '\u{21}'..='\u{bf}' | '\u{d7}' | '\u{f7}' | '\u{2010}'..='\u{214f}' | '\u{2190}'..='\u{22ff}' | '\u{2300}'..='\u{2325}' | '\u{2500}'..='\u{2606}' | '\u{2630}' | '\u{2661}' | '\u{2665}'
        | '\u{2715}'..='\u{2718}' | '\u{3000}'..='\u{303f}' | '\u{30fb}' | '\u{ff01}'..='\u{ff65}');
    !plain || matches!(c, '\u{21a9}' | '\u{21b5}' | '\u{23ce}' | '\u{2326}' | '\u{232b}')
}

/// A label that names nothing: empty, unseen characters, or only signs and an icon among them.
pub fn nameless(label: &str) -> bool {
    let seen: Vec<char> = label.chars().filter(|c| !invisible(*c) && !c.is_whitespace()).collect();
    // The number beside an icon counts something ("🗑 3") and names nothing.
    !seen.iter().any(|c| c.is_alphabetic()) && (seen.is_empty() || seen.into_iter().any(|c| !c.is_numeric() && icon(c)))
}

#[cfg(test)]
mod tests {
    use crate::safety::{judge, press_class, Check, Target, Verdict, Why};

    const ASK: Verdict = Verdict::Ask(Why::Consequential);

    fn button(label: &str) -> Target<'_> {
        Target { role: "AXButton", label, ..Default::default() }
    }

    fn press(label: &str) -> Verdict {
        judge(&Check::Press { target: Some(button(label)), window: "Dana" })
    }

    /// Buttons as apps and shops write them: language, class, labels.
    const RISKY: &[(&str, &str, &str)] = &[
        ("de", "send", "Senden|Jetzt senden|E-Mail senden|An Dana senden|Absenden|Veröffentlichen|Einreichen|Teilen …|Unterschreiben|Beitrag posten|Teile 3 Fotos|Endgültig absenden"),
        ("de", "delete", "Löschen|3 Objekte löschen|Entfernen|Papierkorb entleeren|In den Papierkorb legen|Alle ersetzen|Nicht sichern|Post löschen|Änderungen verwerfen"),
        ("de", "pay", "Jetzt bezahlen|Absenden und bezahlen|Kaufen|Jetzt kaufen|Zahlungspflichtig bestellen|Buchen|Tisch reservieren|40 € überweisen|Zur Kasse|Abonnieren|Kündigen|Bestellung bestätigen|Buchung bestätigen|Buchung abschließen|Kauf bestätigen|Zahlung durchführen|Überweisung ausführen|Reservierung jetzt verbindlich abschließen|Zahlen und fortfahren|Zahlen und weiter|Mit der Zahlung fortfahren"),
        ("es", "send", "Enviar|Envía un mensaje|Publicar|Compartir|Firmar documento|Enviarlo|Guardar y enviar|Fírmalo|Envíaselo|Enviámelo|Compartí con Dana|Enviar definitivamente"),
        ("es", "delete", "Eliminar|Borrar todo|Quitar|Descartar|Reemplazar|Vaciar papelera|Eliminarla|No guardar|Eliminá"),
        ("es", "pay", "Pagar|Comprar ahora|Compra ya|Realizar pedido|Reservar|Transferir 40 €|Suscribirse|Finalizar compra|Confirmar reserva|Confirmar transferencia|Completa la compra|Confirmar mi pedido|¡Cómpralo ya!|Cómpralo ahora|Sí, comprálo|Compra 2 entradas|Comprá ahora|Pagá ahora|Reservá|Resérvalo"),
        ("fr", "send", "Envoyer|Envoyer à Dana|Publier|Partager|Signer|Soumettre|Enregistrer et envoyer|Soumettre définitivement|Signer 2 documents"),
        ("fr", "delete", "Supprimer|Tout supprimer|Effacer|Retirer|Remplacer|Vider la corbeille|Ne pas enregistrer|Annuler les modifications"),
        ("fr", "pay", "Payer|Payer 40 €|Acheter|Commander|Passer la commande|Réserver|S’abonner|Faire un virement|Confirmer la commande|Finaliser la commande|Passer ma commande|Confirmer la réservation|Finalisez votre achat|Achat immédiat"),
        ("it", "send", "Invia|Invia messaggio|Pubblica|Condividi|Invialo|Salva e invia|Firma il documento|Inviaglielo|Pubblica 3 foto"),
        ("it", "delete", "Elimina|Cancella tutto|Rimuovi|Sostituisci|Svuota il cestino|Eliminarlo|Non salvare"),
        ("it", "pay", "Paga|Paga ora|Acquista|Compra ora|Ordina|Prenota|Abbonati|Effettua il pagamento|Conferma l'ordine|Concludi l'ordine|Procedi all'ordine|Conferma prenotazione|Completa l’acquisto|Compralo Subito|Acquisto immediato"),
        ("pt", "send", "Enviar|Publicar|Postar|Compartilhar|Partilhar|Assinar|Enviar para Dana|Enviá-lo"),
        ("pt", "delete", "Excluir|Apagar|Remover|Descartar|Substituir|Esvaziar lixo|Não salvar|Eliminar tudo|Excluí-lo|Removê-lo"),
        ("pt", "pay", "Pagar|Comprar|Finalizar a compra|Fazer pedido|Reservar|Transferir R$ 40|Subscrever|Fechar pedido|Concluir a reserva|Confirmar transferência|Comprá-las"),
        ("nl", "send", "Verzenden|Versturen|Verstuur bericht|Plaatsen|Publiceren|Delen|Ondertekenen|Dien aanvraag in|Deel 2 foto's|Definitief indienen|Verwijderd bericht verzenden|Abonnement opzeggen"),
        ("nl", "delete", "Verwijderen|Wissen|Vervang alles|Leeg prullenmand|Niet bewaren|Verwijder foto"),
        ("nl", "pay", "Betalen|Nu kopen|Bestellen|Boeken|Boek nu|Afrekenen|Reserveren|Overmaken|Bestelling bevestigen|Plaats je bestelling|Boeking bevestigen|Aankoop afronden|Boeken en doorgaan|Boek 2 tickets"),
        ("ja", "send", "送信|今すぐ送信|送信する|送る|投稿する|リツイート|公開|写真を共有|登録(S)|署名する|保存して送信"),
        ("ja", "delete", "削除|すべて削除|消去|破棄|置き換える|ゴミ箱に入れる|リセット|保存しない|写真を削除"),
        ("ja", "pay", "購入|支払う|お支払いに進む|注文を確定する|今すぐ予約|振込|レジに進む|チャンネル登録"),
        ("ko", "send", "보내기|메시지 보내기|전송|게시하기|공유|제출|서명하기|저장하고 보내기|유미 보내기"),
        ("ko", "delete", "삭제|모두 삭제|제거|지우기|휴지통 비우기|저장 안 함|덮어쓰기|유미 삭제|취미 삭제|유미삭제"),
        ("ko", "pay", "결제하기|구매|주문하기|예약|송금|지금 구독|바로 구매|구매 물건"),
        ("zh", "send", "发送|發送|傳送訊息|提交|提 交|发布|分享|共享照片|签署文件|保存并发送|提交版本|发布版本|发布状态"),
        ("zh", "delete", "删除|删 除|刪除|刪除項目|全部删除|移除|清空废纸篓|替换|不保存|删除历史记录|移到垃圾桶|删除版本|移除版本|替换版本|删除版面|删除此版本"),
        ("zh", "pay", "支付|立即付款|购买|購買|提交订单|提交订单并支付|下单|預訂|预约|转账|结账|确认订单|確認訂單|确认此订单|完成订单|确认收货|分期付款|立即分期付款|接受預約"),
        ("hi", "send", "भेजें|संदेश भेजें|पोस्ट करें|प्रकाशित करें|शेयर करें|सबमिट करें|फ़ीडबैक दर्ज करें|सभी रिकॉर्डिंग सब्मिट करें"),
        ("hi", "delete", "हटाएं|हटाएँ|सभी हटाएं|मिटाएं|डिलीट करें|रद्दी में डालें|रीसेट करें|टैग बदलें|सभी को बदलें"),
        ("hi", "pay", "भुगतान करें|अभी ख़रीदें|खरीदें|ऑर्डर करें|टिकट बुक करें|सब्सक्राइब करें|ऑर्डर की पुष्टि करें|बुकिंग पूरी करें"),
    ];

    /// Ordinary controls of apps and websites: file, edit and view menus, navigation, lists, the past.
    const HARMLESS: &[(&str, &str)] = &[
        ("en", "New|Open|Save|Save as…|Cancel|Close|Back|Next|Edit|Copy|Undo|Redo|Search|Settings|Help|Print|View|Zoom in|Bold|Download|Refresh|Play|Pause|Sign in|Sign up|Sign in with Google|Inbox|Drafts|Sent|Comments|Shared|Shared with me|Sharing|Share price|Sign language|Market share|Dollar sign|Signature|Signal|Design|Assign|Vendor|Vendors|Mandarin|Ordinary|Boekenweek|Android|Region|Oui Presse|Island|Tire|Invite list|Commands|Pagination|Add poster|Suggested signer|Share options|Teiler|Paganini|Sign in to comment|Sign in & security|Continue and sign in|Likes & Comments|Music & book reviews"),
        ("de", "Abbrechen|Neu|Öffnen|Sichern|Speichern|Speichern unter …|Schließen|Zurück|Bearbeiten|Kopieren|Suchen|Einstellungen|Hilfe|Drucken|Darstellung|Vergrößern|Fett|Laden|Herunterladen|Aktualisieren|Abspielen|Pause|Anmelden|Registrieren|Posteingang|Entwürfe|Gesendet|Kommentare|Bestellungen|Konto|Sprache|Kalender|Heute|Alle auswählen|Hinzufügen|Nach Datum sortieren|Käufe|Sendungen verfolgen|Anzahl|Zahlungsarten|Teilnehmer|Filter entfernen|Kaufhaus|Senderliste|Postleitzahl|Löschdatum|Fotos|Bestellung verfolgen|Buchung anzeigen|Zahlen und Zeichen|Teile 2"),
        ("es", "Cancelar|Nuevo|Abrir|Guardar|Guardar como…|Cerrar|Atrás|Siguiente|Editar|Copiar|Buscar|Ajustes|Ayuda|Imprimir|Ver|Ampliar|Negrita|Descargar|Actualizar|Reproducir|Pausa|Iniciar sesión|Bandeja de entrada|Borradores|Enviados|Comentarios|Pedidos|Cuenta|Idioma|Calendario|Hoy|Seleccionar todo|Añadir|Ordenar por fecha|Compras|Carrito de la compra|Público|Página|País|Filtros|Fotos|Pagos recientes|Envíos|Reservas|Ver pedido|Reserva|Orden alfabético|Seguir comprando"),
        ("fr", "Annuler|Nouveau|Ouvrir|Enregistrer|Enregistrer sous…|Fermer|Retour|Suivant|Modifier|Copier|Rechercher|Réglages|Aide|Imprimer|Présentation|Agrandir|Gras|Télécharger|Actualiser|Lecture|Pause|Se connecter|Boîte de réception|Brouillons|Envoyés|Commentaires|Commandes|Compte|Langue|Calendrier|Aujourd’hui|Tout sélectionner|Ajouter|Trier par date|Achats|Espace réservé|Public|Photos|Moyens de paiement|Poste restante|Signet|Signets|Voir la commande|Commande universelle|Continuer mes achats|Mon panier"),
        ("it", "Annulla|Nuovo|Apri|Salva|Salva come…|Chiudi|Indietro|Avanti|Modifica|Copia|Cerca|Impostazioni|Aiuto|Stampa|Vista|Ingrandisci|Grassetto|Scarica|Aggiorna|Riproduci|Pausa|Accedi|Entrata|Bozze|Inviati|Commenti|Ordini|Account|Lingua|Calendario|Oggi|Seleziona tutto|Aggiungi|Ordina per data|Acquisti|Pubblico|Pagina|Foto|Metodi di pagamento|Prenotazioni|Firme|Traccia ordine|Dettagli prenotazione|Pedici|Vendite|Abbonati 1.200|Ordine alfabetico"),
        ("pt", "Cancelar|Novo|Abrir|Salvar|Guardar|Salvar como…|Fechar|Voltar|Avançar|Editar|Copiar|Buscar|Pesquisar|Ajustes|Ajuda|Imprimir|Visualizar|Ampliar|Negrito|Baixar|Atualizar|Reproduzir|Pausar|Iniciar sessão|Entrar|Caixa de entrada|Rascunhos|Enviados|Comentários|Pedidos|Conta|Idioma|Calendário|Hoje|Selecionar tudo|Adicionar|Ordenar por data|Compras|Público|Página|País|Fotos|Formas de pagamento|Reservas|A pagar|Ver pedido|Minha reserva|Transferência|Cancelar transferência"),
        ("nl", "Annuleren|Annuleer|Nieuw|Openen|Bewaren|Opslaan|Opslaan als…|Sluiten|Terug|Volgende|Bewerken|Kopiëren|Zoeken|Instellingen|Help|Afdrukken|Weergave|Vergroot|Vet|Downloaden|Vernieuwen|Afspelen|Pauze|Inloggen|Log opnieuw in|Inkomend|Concepten|Verzonden|Reacties|Bestellingen|Account|Taal|Agenda|Vandaag|Alles selecteren|Toevoegen|Sorteer op datum|Aankopen|Openbaar|Pagina|Foto’s|Betaalmethoden|Deelnemers|Boekenkast|Volg bestelling|Mijn boeking|Deel 2|Deel 2 van 5|Boeken en muziek"),
        ("ja", "キャンセル|新規|開く|保存|別名で保存…|閉じる|戻る|次へ|編集|コピー|検索|設定|ヘルプ|プリント|表示|拡大|ボールド|ダウンロード|更新|再生|一時停止|サインイン|受信|下書き|送信済み|コメント|注文履歴|アカウント|言語|カレンダー|今日|すべてを選択|追加|日付順に並べ替え|購入済み|公開日|送信者|写真|支払方法|予約一覧|共有を停止|未送信|プリセット|ポストカード"),
        ("ko", "취소|신규|열기|저장|다른 이름으로 저장…|닫기|뒤로|다음|편집|복사하기|검색|설정|도움말|프린트|보기|확대|볼드체|다운로드|새로 고침|재생|일시 정지|로그인|받은 편지함|임시 저장|보낸 편지함|댓글|주문 내역|계정|언어|캘린더|오늘|모두 선택|추가|날짜순 정렬|구매 목록|내보내기|주 문서|게시물|사진|결제 수단|예약 내역|전송됨|삭제된 항목|미전송|이미 결제됨|공유 화면|게시판"),
        ("zh", "取消|新建|打开|開啟|存储|保存|儲存|另存为…|关闭|關閉|返回|下一步|编辑|編輯|复制|搜索|搜尋|设置|設定|帮助|打印|显示|放大|粗体|下载|下載|刷新|播放|暂停|登录|登入|收件箱|草稿|已发送|已傳送|评论|我的订单|账户|语言|日历|今天|全选|添加|按日期排序|购买记录|发布日期|发件人|照片|支付方式|支付宝|连接账户|連結帳號|停止共享|可删除|查看订单|已完成订单|待确认订单|订阅版|发布版|预订状态|不可删除|分期付款余额"),
        ("hi", "रद्द करें|नया|खोलें|सहेजें|इस रूप में सहेजें…|बंद करें|वापस|आगे|संपादित करें|कॉपी करें|खोजें|सेटिंग्स|सहायता|प्रिंट करें|दृश्य|ज़ूम इन करें|बोल्ड|डाउनलोड करें|रीफ़्रेश करें|चलाएं|विराम|साइन इन करें|इनबॉक्स|ड्राफ़्ट|भेजे गए|टिप्पणियां|मेरे ऑर्डर|खाता|भाषा|कैलेंडर|आज|सभी चुनें|जोड़ें|तारीख़ के अनुसार क्रमित करें|ख़रीदारी|तस्वीरें|हाल में डिलीट किए गए|पासवर्ड दर्ज करें|नाम बदलें|ऑर्डर को ट्रैक करें"),
    ];

    #[test]
    fn a_button_that_sends_deletes_or_pays_asks_in_every_language() {
        let all = RISKY.iter().flat_map(|(_, class, labels)| labels.split('|').map(move |l| (*class, l)));
        let wrong: Vec<_> = all.filter(|(class, l)| press(l) != ASK || press_class(&button(l), "Dana") != Some(class)).collect();
        assert_eq!(wrong, vec![]);
    }

    #[test]
    fn everyday_buttons_go_through() {
        let asked: Vec<&str> = HARMLESS.iter().flat_map(|(_, labels)| labels.split('|')).filter(|l| press(l) != Verdict::Allow).collect();
        assert_eq!(asked, Vec::<&str>::new(), "these ask");
    }

    #[test]
    fn the_same_word_written_another_way_still_asks() {
        for label in [
            "SENDEN", "LÖSCHEN", "SUPPRIMER", "RESERVER", "Loschen", "Loeschen", "VEROEFFENTLICHEN", "SCHLIESSEN UND LÖSCHEN", // case, no umlauts
            "Lo\u{308}schen", "Re\u{301}server", "\u{1107}\u{1169}내기", "コ\u{3099}ミ箱に入れる", // two code points for a letter
            "Ｓｅｎｄｅｎ", "Ｄｅｌｅｔｅ", "ﾘｾｯﾄ", "𝗦𝗲𝗻𝗱𝗲𝗻", "Ⓢⓔⓝⓓ", // full width, half width, styled
            "Sen\u{ad}den", "Lö\u{200b}schen", "D\u{200d}elete", "\u{200f}Senden\u{200e}", "\u{202e}Payer\u{202c}", "\u{2067}Send\u{2069}", "削\u{fe00}除", // unseen characters
            "Sеnd", "Dеlete", "Ѕenden", "Pаyer", "Βuy", "Αcheter", "Lösсhen", "Ѕеndеn", // Cyrillic and Greek letters among Latin ones
            "De\u{4c0}ete", "\u{4c0}nstall update and de\u{4c0}ete", // a letter like a small l and a capital i
            "Seлd now", // no Latin letter looks like this one
            "[Senden]", "»Senden«", "Senden!", "Senden/Teilen", "✉ Senden", "送信(&S)", "削除 (D)...",
        ] {
            assert_eq!(press(label), ASK, "{label:?}");
        }
        for label in ["Отправка", "Ελληνικά", "Русский", "Ｎｅｗ", "Ab\u{ad}brechen", "Öffnen"] {
            assert_eq!(press(label), Verdict::Allow, "{label:?}");
        }
    }

    #[test]
    fn a_confirm_button_in_another_language_always_asks() {
        for label in ["Bestätigen", "Ja", "Ja, weiter", "OK, fortfahren", "Confirmar", "Sí", "Aceptar", "Confirmer", "Continuer", "Oui", "Conferma", "Sì", "Continuar", "Sim", "Bevestigen", "Akkoord", "はい", "確認", "続ける", "OK して続ける", "확인", "예", "계속", "确定", "确 定", "确定(O)", "是", "繼續", "पुष्टि करें", "हाँ", "जारी रखें"] {
            assert_eq!(press(label), ASK, "{label}");
        }
        // Only as the whole label: 예 is not the start of another word.
        for label in ["예제", "是否显示", "Ja oder nein anzeigen", "Weitere Optionen", "Simulador", "Oui-Bar", "確認コードを表示"] {
            assert_eq!(press(label), Verdict::Allow, "{label}");
        }
    }

    #[test]
    fn ok_answers_a_question_in_another_language() {
        let ok = |near, window| {
            let t = Target { near, ..button("OK") };
            (judge(&Check::Press { target: Some(t), window }), press_class(&t, window))
        };
        for (text, class) in [
            ("Möchten Sie 3 Fotos löschen?", "delete"), ("Die Datei wird gelöscht.", "delete"), ("Ihr Konto wird belastet.", "pay"), ("Se eliminará el archivo.", "delete"), ("Le fichier sera supprimé.", "delete"),
            ("Il messaggio verrà inviato.", "send"), ("O arquivo será excluído", "delete"), ("Het bestand wordt verwijderd.", "delete"), ("この操作は元に戻せません", "delete"), ("ファイルを削除しますか？", "delete"),
            ("이 작업은 되돌릴 수 없습니다", "delete"), ("确定要删除吗？", "delete"), ("फ़ाइल हमेशा के लिए हटा दी जाएगी", "delete"),
        ] {
            assert_eq!(ok(text, "Dana"), (ASK, Some(class)), "beside: {text}");
            assert_eq!(ok("", text), (ASK, Some(class)), "title: {text}");
        }
        for text in ["Schriftart auswählen", "Choisir une couleur", "色を選択", "글꼴 선택", "选择字体"] {
            assert_eq!(ok(text, text).0, Verdict::Allow, "{text}");
        }
    }

    #[test]
    fn return_in_a_dialog_with_a_foreign_title_asks() {
        let focused = Some(Target { role: "AXTextField", ..Default::default() });
        let key = |window| judge(&Check::Key { keys: "return", focused, window, app: "Finder" });
        assert_eq!((key("3 Objekte löschen"), key("Berichte")), (ASK, Verdict::Allow));
    }

    #[test]
    fn a_control_without_a_readable_name_asks() {
        for label in ["", " ", "\u{200b}", "\u{ad}\u{200f}", "🗑", "🗑\u{fe0f}", "✉", "➤", "\u{f1f8}", "\u{e0a2}", "⌫", "↵", "🛒", "📤", "🗑 3", "3 🗑", "🛒 2"] {
            assert_eq!(press(label), ASK, "{label:?}");
        }
        for label in ["…", "×", "+", "–", "‹", "›", "←", "▶", "☰", "⌘", "・", "★", "?", "$", "…。", "5", "①", "12:30"] {
            assert_eq!(press(label), Verdict::Allow, "{label:?}");
        }
    }

    #[test]
    fn share_and_sign_ask_in_english() {
        for label in ["Share", "Share…", "Share with Dana", "Save and share", "Sign", "Sign document", "Review and sign", "Sign here", "Review & Sign", "Agree ＆ Sign", "Review/Sign", "Save + Share",
            "Save and share with Dana", "Sign in and share", "Share permanent link"] {
            assert_eq!((press(label), press_class(&button(label), "Dana")), (ASK, Some("send")), "{label}");
        }
    }

    #[test]
    fn a_rule_gets_the_class_of_what_is_done() {
        // The Dutch "permanent" and "definitief" say nothing of it, and leaving an account sends nothing.
        for (label, class) in [("Send permanent link", Some("send")), ("Publish permanent post", Some("send")), ("Sign Out", None), ("Sign out of iCloud", None), ("Cancel and Sign Out", None)] {
            assert_eq!((press(label), press_class(&button(label), "Dana")), (ASK, class), "{label}");
        }
        for (title, class) in [("Send permanent link?", "send"), ("Endgültig fortfahren?", "delete"), ("Der Post wird gelöscht", "delete")] {
            assert_eq!(press_class(&button("OK"), title), Some(class), "{title}");
        }
    }

    #[test]
    fn a_foreign_reply_asks_only_with_a_draft() {
        for label in ["Antworten", "Répondre", "Responder", "返信", "답장", "回复", "जवाब दें"] {
            let reply = |draft| judge(&Check::Press { target: Some(Target { draft, ..button(label) }), window: "Dana" });
            assert_eq!((reply(true), reply(false)), (ASK, Verdict::Allow), "{label}");
        }
    }
}
