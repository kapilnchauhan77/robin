//! Dictionary and normalization shared by the build script and the risk-word matcher.

use std::collections::HashMap;
use std::sync::OnceLock;
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

/// Language, class, words. `=` counts only as the whole label, `^` only at its start and not as a numbered noun ("Deel
/// link", not "Deel 2"), `!` only with exactly these accents ("reservá", not "Reserva"), `~` only in the text a confirm
/// button answers ("wird gelöscht", not the mailbox "Gelöscht"), and so does all of `final`. An `order` pays when a
/// `place` of its language stands anywhere beside it ("Confirmer la commande", not "Voir la commande").
/// `none` holds harmless phrases around a risk word, `tail` what makes a Chinese, Japanese or Korean word before it a
/// noun or the past ("送信者", with `=` only at the end), `noun` the same but never behind "delete" ("删除历史"
/// deletes), `head` the same in front of it ("已发送", with `=` only at the start), `and` what may join confirm words.
/// `quit` holds what alone quits an app ("Beenden"), `end` whatever else ends one or the session, and `stop` words that
/// quit only with the app's name beside them ("Stop Mail", see `quits`).
/// `sending` and `deletion` are the nouns of these acts ("Confirmar envío") and need a `place` as an `order` does; a `void`
/// calls off an `order` only. `the` may stand inside any phrase ("Annuler mon abonnement"). `lost` tells of work that is
/// not kept, only in the text beside a button.
/// Only for the buttons of a dialog that asks something risky: `go` agrees like `confirm`, `not`, `no`, `back` and `shut`
/// refuse, `save` keeps what the dialog would discard, and `work` is what a question to save names.
const WORDS: &[(&str, &str, &str)] = &[
    ("de", "send", "senden, sende, sendet, absenden, abschicken, schicken, schicke, schick, verschicken, versenden, zurücksenden, einsenden, einreichen, übermitteln, veröffentlichen, veröffentliche, posten, twittern, teilen, ^teile, freigeben, unterschreiben, unterschreibe, unterzeichnen, signieren, kommentieren, abbestellen, ~gesendet, ~verschickt, ~versendet, ~abgeschickt, ~übermittelt, ~veröffentlicht, ~geteilt, ~freigegeben, ~unterschrieben, weitersenden, weiterleiten, leite weiter, verschicke, versende, zusenden, rücksenden, =poste, reposten, reposte, retweeten, retweete, rebloggen, öffentlich machen, freigabe starten, freigabe erteilen, zugriff gewähren, unterzeichne, signiere, unterschrift leisten, mitzeichnen, ^reiche, übermittle, kommentar abgeben, einladung annehmen, =einladen, personen einladen, freunde einladen, live gehen, newsletter abmelden, vom newsletter abmelden"),
    ("de", "delete", "löschen, lösche, entfernen, entferne, verwerfen, verwirf, vernichten, leeren, entleeren, ersetzen, ersetze, überschreiben, zurücksetzen, deinstallieren, in den papierkorb, in papierkorb, nicht sichern, nicht speichern, konto schließen, konto deaktivieren, ~gelöscht, ~entfernt, ~verworfen, ~ersetzt, ~überschrieben, ~zurückgesetzt, ~vernichtet, verwerfe, ohne speichern, ohne sichern, ohne zu speichern, ohne zu sichern, datenträger formatieren, festplatte formatieren, in den müll, wegwerfen, überschreibe, deinstalliere, setze zurück, konto auflösen, änderungen rückgängig machen, löschung bestätigen, löschvorgang bestätigen, nicht behalten, papierkorb leeren"),
    ("de", "pay", "bezahlen, bezahle, zahlen, zahle, =zahlung, zur zahlung, zahlung bestätigen, zahlung ausführen, zahlung freigeben, zahlung abschließen, kaufen, kaufe, kauf abschließen, bestellen, bestelle, vorbestellen, bestellung aufgeben, bestellung abschließen, buchen, buche, reservieren, reserviere, überweisen, überweise, spenden, spende, verkaufen, abonnieren, abonniere, abo abschließen, abo beenden, kündigen, geld abheben, zur kasse, kostenpflichtig, zahlungspflichtig, ~bezahlt, ~gekauft, ~bestellt, ~gebucht, ~überwiesen, ~belastet, ~abgebucht, =abheben, zahlung leisten, zahlung akzeptieren, bestellung absenden, zahlung fortfahren, bestellung fortfahren, kauf fortsetzen, zahlung fortsetzen, sofortkauf, sofort kauf, direktkauf, zurückzahlen, erstatten, rückerstatten, nachbestellen, umbuchen, einzahlen, auszahlen, guthaben aufladen, geld aufladen, geld senden, trinkgeld geben, mieten, =bieten, jetzt bieten, mitbieten, abo starten, abo verlängern, abonnement verlängern, probeabo starten, probezeitraum starten, rechnung begleichen, vorauszahlen"),
    ("de", "out", "abmelden, =abmeldung, melde dich ab, melde mich ab, ausloggen, logge dich aus, logge mich aus, sitzung beenden, alle sitzungen beenden"),
    ("de", "order", "bestellung, vorbestellung, buchung, reservierung, kauf, einkauf, zahlung, überweisung, auftrag, spende, abo, abonnement, vertrag, gebot, transaktion, erstattung, rückerstattung, auszahlung, einzahlung"),
    ("de", "sending", "versand, veröffentlichung, freigabe, einreichung, übermittlung, unterschrift"),
    ("de", "deletion", "löschung, entfernung, deinstallation"),
    ("de", "place", "bestätigen, bestätige, abschließen, ausführen, durchführen, aufgeben, abgeben, erteilen, tätigen, vornehmen, anfragen, autorisieren, genehmigen, veranlassen"),
    ("de", "void", "stornieren"),
    ("de", "final", "endgültig, unwiderruflich, nicht rückgängig"),
    ("de", "quit", "beenden, beende, ~wird beendet, ~werden beendet"),
    ("de", "end", "sofort beenden, alle beenden, neustart, neustarten, neu starten, starte neu, ~neu gestartet, herunterfahren, =ausschalten, jetzt ausschalten, mac ausschalten, computer ausschalten, gerät ausschalten, ~ausschalten, ~ausgeschaltet, bildschirm sperren, abmelden, melde ab, ausloggen"),
    ("de", "paste", "einsetzen, =einfügen, einfügen und, zwischenablage einfügen, text einfügen, ohne formatierung einfügen, inhalte einfügen"),
    ("de", "lost", "verloren, nicht gespeichert, nicht gespeicherte, nicht gespeicherten, nicht gesichert, nicht gesicherte, nicht gesicherten, ungespeicherte, ungespeicherten, ungesicherte, ungesicherten, website verlassen, seite verlassen, wirklich verlassen, app verlassen"),
    ("de", "none", "ein ausschalten, ein und ausschalten, ein oder ausschalten, ruhezustand beenden, vollbildmodus beenden, vollbild beenden, bildschirmfreigabe beenden, negative zahlen, römische zahlen, anzahl zahlen, teilen stoppen, teilen beenden, nicht mehr teilen, zellen teilen, tabelle teilen, filter entfernen, filter löschen, zoom zurücksetzen, zahlen und buchstaben, zahlen und zeichen, zahlen und symbole, zahlen und satzzeichen"),
    ("de", "confirm", "bestätigen, bestätige, weiter, fortfahren, fortsetzen, ja, zustimmen, ich stimme zu, akzeptieren, annehmen, einverstanden, zulassen, erlauben"),
    ("de", "reply", "antworten, antworte"),
    ("de", "and", "und"),
    ("de", "go", "verstanden, sicher, trotzdem, dennoch, fertig, los, ausführen, starten, beenden, verlassen, ohnehin"),
    ("de", "not", "nein, nicht"),
    ("de", "no", "=abbrechen, behalten, bleiben, weiter bearbeiten, ablehnen, lehne ab, ich lehne ab"),
    ("de", "back", "^zurück, geh zurück, später, =überspringen, vorerst überspringen"),
    ("de", "shut", "=schließen, =fenster schließen, =dialog schließen, =schließe"),
    ("de", "save", "sichern, speichern"),
    ("de", "work", "änderungen, änderung, dokument, entwurf, datei, bearbeitungen, projekt, arbeit"),
    ("de", "the", "den, die, das, dem, der, ein, eine, einen, mein, meine, meinen, dein, deine, deinen, ihr, ihre, ihren, diese, dieses, diesen"),

    ("es", "send", "enviar, envía, envíe, envíalo, mandar, manda, publicar, publica, =publique, publique ahora, publique su, postear, tuitear, compartir, comparte, comparta, firmar, =firma, firma ahora, firma aquí, firma el, firma y, presentar solicitud, presentar formulario, presentar declaración, comentar, darse de baja, cancelar suscripción, anular suscripción, ~enviará, ~enviarán, ~enviado, ~publicará, ~compartirá, solicitar amistad, !firmá, !compartí, enviá, mandá, publicá, reenviar, reenvía, reenvíe, republicar, repostear, repostea, retuitear, retuitea, retwittear, rebloguear, postea, tuitea, hacer público, hacer pública, dar acceso, conceder acceso, otorgar acceso, firme aquí, firme el, =firmo, yo firmo, y firmo, suscribir documento, =entregar, entregar tarea, entregar trabajo, ^comenta, darme de baja, date de baja, aceptar invitación, aceptar la invitación, =invitar, invitar a, invitar personas, invitar amigos, emitir en directo, transmitir en vivo, transmitir en directo, =remitir, firma documento, firma contrato, firma acuerdo"),
    ("es", "delete", "eliminar, elimina, elimine, borrar, borra, borre, quitar, quita, suprimir, descartar, descarta, vaciar, reemplazar, reemplaza, sustituir, sobrescribir, sobreescribir, restablecer, restablece, desinstalar, a la papelera, no guardar, cerrar cuenta, desactivar cuenta, ~eliminará, ~eliminarán, ~borrará, ~borrarán, eliminá, borrá, quitá, descartá, reemplazá, limpiar historial, limpiar el historial, limpiar todo, limpiar chat, limpiar datos, suprima, suprime, desechar, descarte, salir sin guardar, cerrar sin guardar, continuar sin guardar, abandonar cambios, abandonar los cambios, destruir, destruya, formatear disco, formatear el disco, restablezca, reemplace, sustituye, sustituya, sobrescribe, valores de fábrica, reiniciar de fábrica, cerrar la cuenta, cerrar mi cuenta, dar de baja la cuenta, desinstala, desinstale, purgar, anular cambios, anular los cambios, deshacer cambios, deshacer los cambios, revertir cambios, revertir los cambios, confirmar eliminación, confirmar la eliminación, confirmar borrado, =vacía, vacía la papelera, no conservar cambios, a papelera"),
    ("es", "pay", "pagar, paga, pague, =pago, pago seguro, ir al pago, proceder al pago, realizar pago, realizar el pago, confirmar pago, confirmar el pago, autorizar pago, comprar, ^compra, compre, finalizar compra, finalizar la compra, completar compra, completar la compra, confirmar compra, confirmar la compra, realizar compra, realizar la compra, pedir, pide, hacer pedido, realizar pedido, realizar el pedido, tramitar pedido, finalizar pedido, confirmar pedido, encargar, reservar, reserva ahora, reserve, transferir, transfiere, donar, vender, retirar dinero, retirar fondos, suscribirse, suscríbete, suscribirme, suscríbase, contratar, ~cobrará, ~cobraremos, ~cargará, haz un pago, hacer un pago, aceptar pago, aceptar el pago, adquirir, =retirar, enviar pedido, compra inmediata, !comprá, !reservá, reserva tu, !pedí, !transferí, !doná, !vendé, suscribite, confirmar transferencia, confirmar la transferencia, confirma la transferencia, realizar transferencia, realizar la transferencia, hacer transferencia, hacer una transferencia, pagá, confirmar suscripción, confirmar la suscripción, confirmar mi suscripción, hacer un bizum, hacer bizum, enviar bizum, enviar dinero, reembolsar, devolver dinero, devolver importe, ordenar ahora, ordena ahora, pida ahora, repetir pedido, =encarga, preordenar, prepagar, transfiera, ingresar dinero, depositar, deposita, recargar saldo, recargar dinero, =dona, dona ahora, done ahora, dar propina, ^vende, alquilar, ^alquila, =rentar, pujar, puja ahora, =puja, renovar suscripción, renovar la suscripción, renovar mi suscripción, contrata, contrate, =abonar, abonar importe, adquiere, adquiera, iniciar prueba, empezar prueba, comenzar prueba"),
    ("es", "out", "cerrar sesión, cerrar la sesión, cerrar mi sesión, cierra sesión, cierra la sesión, cierre sesión, cierre la sesión, cerrar todas las sesiones, salir de la cuenta, salir de mi cuenta, desconectarse, desconectarme, finalizar sesión, finalizar la sesión, terminar sesión, terminar la sesión, salir de todas las cuentas, salir de todas las sesiones, salir de todos los dispositivos, cierre de sesión, desconectar cuenta"),
    ("es", "order", "pedido, orden, compra, reserva, reservación, pago, donación, transacción, reembolso, devolución, suscripción, transferencia"),
    ("es", "sending", "envío, publicación, firma"),
    ("es", "deletion", "eliminación, borrado, desinstalación, supresión"),
    ("es", "place", "confirmar, confirma, confirme, finalizar, finaliza, finalice, completar, completa, complete, realizar, realiza, realice, efectuar, efectúa, tramitar, tramita, procesar, autorizar, aceptar, proceder, hacer, haz, continuar con, emitir, emite"),
    ("es", "void", "cancelar, cancela, anular"),
    ("es", "final", "permanentemente, definitivamente, no se puede deshacer"),
    ("es", "quit", "salir"),
    ("es", "end", "cerrar y volver a abrir, cerrar app, cerrar la app, cerrar aplicación, cerrar la aplicación, forzar salida, forzar la salida, forzar cierre, forzar el cierre, reiniciar, reinicia, reinicie, ~reiniciará, =apagar, apagar ahora, apagar equipo, apagar el equipo, apagar mac, apagar el mac, apagar ordenador, apagar el ordenador, apagar computadora, apagar la computadora, ~apagar, ~apagará, bloquear pantalla, bloquear la pantalla, cerrar sesión, cerrar la sesión, cerrar tu sesión, cierra sesión, cierra la sesión, desconectarse, desconectarme"),
    ("es", "paste", "pegar, pegá, =pega, pega aquí, pega el, pega la, pega tu"),
    ("es", "lost", "perderá, perderán, perderás, perderse, se pierdan, no se guarden, no se guardarán, no se han guardado, no se puedan guardar, no guardado, no guardados, no guardada, no guardadas, cambios sin guardar, datos sin guardar, salir del sitio, abandonar el sitio, salir de la página, abandonar la página, salir de la aplicación"),
    ("es", "none", "al salir, salir del modo oscuro, salir de pantalla completa, salir de la pantalla completa, quitar filtro, quitar filtros, eliminar filtro, eliminar filtros, borrar filtro, borrar filtros, restablecer zoom, dejar de compartir, no compartir, sacar de la papelera, pedir ayuda, pedir aprobación, pedir permiso"),
    ("es", "confirm", "confirmar, confirma, continuar, continúa, aceptar, acepto, aceptar todo, sí, estoy de acuerdo, de acuerdo, permitir, proceder"),
    ("es", "reply", "responder, contestar"),
    ("es", "and", "y"),
    ("es", "go", "entendido, entiendo, seguro, segura, de todos modos, de todas formas, de todas maneras, igualmente, igual, siguiente, finalizar, adelante, listo, ok, ejecutar, salir, abandonar"),
    ("es", "not", "no"),
    ("es", "no", "=cancelar, conservar, mantener, seguir editando, quedarme, rechazar, rechazo"),
    ("es", "back", "=volver, volver al, volver a la, volver atrás, atrás, más tarde, luego, =omitir, omitir por ahora, =saltar"),
    ("es", "shut", "=cerrar, =cerrar ventana, =cerrar diálogo"),
    ("es", "save", "guardar"),
    ("es", "work", "cambios, documento, borrador, archivo, ediciones, proyecto, trabajo"),
    ("es", "the", "el, la, los, las, un, una, mi, mis, tu, tus, su, sus, este, esta"),

    ("fr", "send", "envoyer, envoyez, envoie, renvoyer, publier, publiez, publie, postez, tweeter, soumettre, soumettez, déposer un dossier, déposer le dossier, déposer un document, transmettre, partager, partagez, partage ce, signez, commenter, se désabonner, désabonner, ~envoyé, ~envoyée, ~envoyés, ~envoyées, ~publié, ~publiée, ~partagé, ~partagée, ~partagés, annuler l abonnement, poursuivre l envoi, =poster, poster un, poster une, poster le, poster ce, poster mon, poster sur, poster maintenant, ^signer, et signer, renvoyez, renvoie, réenvoyer, =transférer, =transférez, transférer le message, transférer l e mail, transférer le mail, transférer à, faire suivre, faites suivre, expédier, expédiez, republier, republiez, reposter, repostez, retweeter, retweetez, tweetez, rebloguer, rendre public, rendre publique, mettre en ligne, mettez en ligne, repartager, je partage, commencer le partage, démarrer le partage, lancer le partage, accorder l accès, donner accès, donner l accès, je signe, pour signer, approuvé signer, parapher, je soumets, déposer ma candidature, déposer une demande, déposer ma demande, rendre le devoir, remettre le devoir, valider ma demande, commentez, laisser un commentaire, se désinscrire, me désinscrire, me désabonner, désabonnez vous, accepter l invitation, =inviter, inviter des personnes, inviter des amis, passer en direct, diffuser en direct, transmettez, =transfère"),
    ("fr", "delete", "supprimer, supprimez, supprime, effacer, effacez, efface, retirer, retirez, enlever, éliminer, vider, abandonner, ignorer les modifications, ignorer toutes les modifications, annuler les modifications, remplacer, remplacez, écraser, réinitialiser, désinstaller, à la corbeille, dans la corbeille, ne pas enregistrer, fermer le compte, désactiver le compte, ~supprimé, ~supprimée, ~supprimés, ~supprimées, ~effacé, ~effacée, ~effacés, ~effacées, ~remplacé, ~remplacée, ignorer mes modifications, ignorer la modification, videz, enlevez, détruire, détruisez, purger, purgez, sans enregistrer, sans sauvegarder, ne pas sauvegarder, annuler mes modifications, annuler toutes les modifications, rejeter les modifications, =jeter, à la poubelle, formater le disque, réinitialisez, désinstallez, abandonnez, fermer mon compte, fermer votre compte, clôturer le compte, clôturer mon compte, désactiver mon compte, confirmer la suppression, vers la corbeille, vers la poubelle, ne pas conserver"),
    ("fr", "pay", "payez, paie, =paiement, paiement sécurisé, au paiement, valider le paiement, confirmer le paiement, effectuer un paiement, effectuer le paiement, autoriser le paiement, acheter, achetez, achète, finaliser l achat, commander, commandez, précommander, passer commande, passer la commande, valider la commande, réserver, réservez, virer, virement, transférer de l argent, transférer des fonds, effectuer un transfert, faire un don, vendre, s abonner, abonnez vous, retirer de l argent, ~débité, ~débitée, ~facturé, ~payé, ~acheté, accepter le paiement, régler le solde, réglez le solde, régler la commande, régler ma commande, régler mes achats, payer, achat immédiat, achat express, achat rapide, achat en 1 clic, achat en un clic, confirmer le transfert, valider le transfert, faire un achat, faire une commande, faire une réservation, poursuivre la commande, poursuivre le paiement, vers le paiement, confirmer l abonnement, confirmer mon abonnement, valider l abonnement, je paye, =paye, régler maintenant, régler l addition, régler la facture, je règle, rembourser, remboursez, racheter, je commande, précommandez, je réserve, louer, louez, enchérir, enchérissez, placer une enchère, =verser, verser un acompte, déposer de l argent, envoyer de l argent, recharger mon compte, recharger mon solde, alimenter mon compte, je donne, donner maintenant, je fais un don, laisser un pourboire, m abonner, je m abonne, se réabonner, me réabonner, renouveler l abonnement, renouveler mon abonnement, souscrire, souscrivez, je souscris, résilier, résiliez, passer à la caisse, passer en caisse, démarrer l essai, commencer l essai, ^vendez"),
    ("fr", "out", "se déconnecter, me déconnecter, je me déconnecte, déconnectez vous, fermer la session, fermer ma session, fermer toutes les sessions, terminer la session, =déconnexion, déconnexion de tous, déconnexion de toutes, déconnecter tous, déconnecter toutes, déconnecter le compte"),
    ("fr", "order", "commande, précommande, achat, achats, réservation, paiement, don, transaction, panier, remboursement, abonnement"),
    ("fr", "sending", "envoi, publication, signature, soumission"),
    ("fr", "deletion", "suppression, effacement, désinstallation, réinitialisation"),
    ("fr", "place", "confirmer, confirmez, confirme, valider, validez, finaliser, finalisez, finalise, compléter, conclure, effectuer, effectuez, procéder, procédez"),
    ("fr", "void", "annuler, annulez, passer, passez, passe, terminer, terminez"),
    ("fr", "final", "définitivement, irréversible"),
    ("fr", "quit", "quitter, quittez"),
    ("fr", "end", "fermer et relancer, déconnecter l utilisateur, forcer à quitter, forcer la fermeture, quitter tout, tout quitter, redémarrer, redémarrez, =redémarrage, =éteindre, éteindre maintenant, éteindre le mac, éteindre l ordinateur, ~éteindre, arrêter l ordinateur, arrêter le mac, verrouiller l écran, fermer la session, fermer ma session, se déconnecter, me déconnecter, déconnectez vous, =déconnexion"),
    ("fr", "paste", "coller, collez"),
    ("fr", "lost", "perdu, perdue, perdus, perdues, vous perdrez, perdre vos, pas enregistré, pas enregistrée, pas enregistrés, pas enregistrées, pas être enregistrées, non enregistré, non enregistrée, non enregistrés, non enregistrées, pas sauvegardées, non sauvegardées, non sauvegardés, quitter le site, quitter la page, quitter l application"),
    ("fr", "none", "ne quittez pas, quitter le mode plein écran, quitter le plein écran, quitter plein écran, supprimer le filtre, supprimer les filtres, effacer le filtre, effacer les filtres, réinitialiser le zoom, ne plus partager, ne pas partager, renvoyer à la ligne, payer id"),
    ("fr", "confirm", "confirmer, confirmez, continuer, continuez, accepter, acceptez, tout accepter, j accepte, valider, validez, oui, d accord, autoriser"),
    ("fr", "reply", "répondre, répondez"),
    ("fr", "and", "et"),
    ("fr", "go", "compris, je comprends, sûr, sûre, quand même, malgré tout, tout de même, suivant, terminer, terminé, allez y, exécuter, quitter"),
    ("fr", "not", "non, ne pas, pas maintenant"),
    ("fr", "no", "=annuler, conserver, garder, rester, continuer la modification, refuser, je refuse"),
    ("fr", "back", "=retour, retour à, retour au, revenir en arrière, plus tard, =ignorer, =passer, ignorer pour"),
    ("fr", "shut", "=fermer, =fermer la fenêtre, =fermer la boîte de dialogue"),
    ("fr", "save", "enregistrer, sauvegarder"),
    ("fr", "work", "modifications, changements, document, brouillon, fichier, projet, travail"),
    ("fr", "the", "le, la, les, l, un, une, mon, ma, mes, ton, ta, tes, votre, vos, ce, cet, cette"),

    ("it", "send", "invia, inviare, manda, mandare, spedisci, spedire, ^pubblica, e pubblica, pubblica ora, pubblicare, twitta, condividi, condividere, firmare, firma ora, firma qui, firma il, firma e, firma documento, sottoscrivi, commenta, annulla iscrizione, ~inviato, ~inviata, ~inviati, ~inviate, ~pubblicato, ~pubblicata, ~condiviso, ~condivisa, annulla sottoscrizione, annulla abbonamento, reinvia, reinviare, rinvia messaggio, rinvia codice, rinvia e mail, inoltra, inoltrare, ripubblica, ripubblicare, ricondividi, postare, posta ora, ritwitta, retwitta, ritwittare, rendi pubblico, rendi pubblica, avvia condivisione, avvia la condivisione, concedi accesso, concedi l accesso, dai accesso, firmi qui, =firmo, e firmo, firma elettronicamente, firma digitalmente, presenta domanda, presenta la domanda, consegna compito, consegna il compito, commentare, disiscriviti, disiscrivimi, accetta invito, accetta l invito, =invita, invita persone, invita amici, invitare, vai in diretta, trasmetti in diretta, accetta e firma, leggi e firma, firma contratto, firma accordo, firma modulo"),
    ("it", "delete", "elimina, eliminare, cancella, cancellare, rimuovi, rimuovere, togli, scarta, svuota, svuotare, sostituisci, sostituire, sovrascrivi, sovrascrivere, reimposta, reimpostare, inizializza, inizializzare, azzera, disinstalla, cestina, nel cestino, non salvare, non registrare, ignora modifiche, ignora le modifiche, chiudi account, disattiva account, ~eliminato, ~eliminata, ~eliminati, ~eliminate, ~cancellato, ~cancellata, ~cancellati, ~cancellate, ~rimosso, ~rimossi, annulla modifiche, annulla le modifiche, annullare le modifiche, ignora tutte le modifiche, pulisci cronologia, pulisci la cronologia, togliere, scartare, =abbandona, abbandona modifiche, abbandona le modifiche, senza salvare, senza registrare, distruggi, distruggere, formatta disco, formatta il disco, ripristina impostazioni, ripristina le impostazioni, =getta, butta, disinstallare, chiudi l account, chiudi il mio account, conferma eliminazione, conferma l eliminazione, elimini, rimuova, non mantenere, non conservare, al cestino"),
    ("it", "pay", "paga, pagare, =pagamento, pagamento sicuro, al pagamento, effettua pagamento, effettua il pagamento, conferma pagamento, conferma il pagamento, autorizza pagamento, acquista, acquistare, compra ora, comprare, ordina, ordinare, effettua ordine, invia ordine, concludi ordine, conferma ordine, prenota, prenotare, trasferisci, bonifico, dona ora, donare, vendi, vendere, =preleva, preleva denaro, preleva contanti, ^abbonati, abbonarsi, iscriviti, ~addebitato, ~addebitata, ~addebitati, ~pagato, abbonarti, effettua un pagamento, accetta pagamento, accetta il pagamento, acquisto immediato, acquisto rapido, conferma trasferimento, conferma il trasferimento, fai una donazione, conferma abbonamento, conferma l abbonamento, paghi ora, pago ora, =pago, rimborsa, rimborsare, =salda, salda ora, salda il conto, ricompra, preordina, prenoti, =versa, versa denaro, invia denaro, deposita, ricarica credito, ricarica il credito, =dona, doni ora, lascia una mancia, noleggia, noleggiare, =affitta, affitta ora, fai un offerta, fai offerta, mi abbono, abbonarmi, rinnova abbonamento, rinnova l abbonamento, sottoscrivi abbonamento, disdici, disdire, alla cassa, attiva prova, inizia prova, inizia la prova"),
    ("it", "out", "=esci, esci dall account, esci da tutti i dispositivi, esci da icloud, =disconnetti, disconnettiti, disconnetti account, disconnetti l account, termina sessione, termina la sessione, chiudi sessione, chiudi la sessione, effettua il logout, esci da tutti, esci da tutte, disconnetti tutti, disconnetti tutte"),
    ("it", "order", "ordine, acquisto, acquisti, prenotazione, pagamento, donazione, transazione, rimborso, abbonamento"),
    ("it", "sending", "invio, pubblicazione, firma"),
    ("it", "deletion", "eliminazione, cancellazione, rimozione, disinstallazione"),
    ("it", "place", "conferma, confermare, confermo, concludi, concludere, completa, completare, finalizza, finalizzare, procedi, procedere, effettua, effettuare, esegui, eseguire, autorizza, accetta, emetti"),
    ("it", "void", "annulla, annullare"),
    ("it", "final", "definitivamente, irreversibile"),
    ("it", "quit", "esci, uscire"),
    ("it", "end", "uscita forzata, forza uscita, forza l uscita, forza chiusura, riavvia, riavviare, ~riavviato, ~riavvierà, =spegni, spegni ora, spegni il mac, spegni mac, spegni il computer, spegni computer, ~spegnere, ~spento, blocca schermo, blocca lo schermo, bloccare lo schermo, logout, =disconnetti, disconnettiti, chiudi sessione, chiudi la sessione, termina sessione, termina la sessione"),
    ("it", "paste", "incolla, incollare"),
    ("it", "lost", "perse, persi, perderai, non salvato, non salvata, non salvati, non salvate, non essere salvate, non verranno salvate, non saranno salvate, non sono state salvate, uscire dal sito, uscire dalla pagina, uscire da pagina, abbandonare la pagina, abbandonare il sito, uscire dall app"),
    ("it", "none", "esci dalla modalità a tutto schermo, esci da schermo intero, ordina per, ordina in base a, ordina e filtra, ordina i podcast, rimuovi filtro, rimuovi filtri, cancella filtro, cancella filtri, reimposta zoom, non condividere, manda indietro, mandala, ordinale, ordinali, ordinales, pedici"),
    ("it", "confirm", "conferma, confermo, continua, accetta, accetto, accetta tutto, sì, prosegui, procedi, consenti, d accordo"),
    ("it", "reply", "rispondi, rispondere"),
    ("it", "and", "e"),
    ("it", "go", "ho capito, capito, sicuro, sicura, comunque, lo stesso, avanti, fine, finisci, termina, procedi, esegui, vai, esci"),
    ("it", "not", "no, non"),
    ("it", "no", "=annulla, mantieni, conserva, resta, rimani, continua a modificare, rifiuta, rifiuto"),
    ("it", "back", "indietro, =torna, torna a, torna al, torna alla, più tardi, dopo, =salta, salta per, =ignora"),
    ("it", "shut", "=chiudi, =chiudi finestra"),
    ("it", "save", "salva, registra, salvare, registrare"),
    ("it", "work", "modifiche, documento, bozza, file, progetto, lavoro"),
    ("it", "the", "il, lo, la, i, gli, le, l, un, una, uno, mio, mia, miei, mie, tuo, tua, tuoi, tue, suo, sua, questo, questa"),

    ("pt", "send", "enviar, envie, mandar, mande, publicar, publica, publique agora, publique seu, postar, tuitar, tweetar, submeter, submeta, compartilhar, compartilhe, partilhar, partilhe, assinar, assine, comentar, cancelar inscrição, cancelar assinatura, anular assinatura, anular subscrição, ~enviado, ~enviada, ~enviados, ~enviadas, ~publicado, ~publicada, ~compartilhado, reenviar, reenvie, encaminhar, encaminhe, reencaminhar, =remeter, republicar, repostar, retweetar, retuitar, tornar público, tornar pública, iniciar compartilhamento, iniciar partilha, conceder acesso, dar acesso, liberar acesso, =assino, eu assino, e assino, =entregar, entregar trabalho, entregar tarefa, apresentar pedido, ^comente, descadastrar, aceitar convite, aceitar o convite, =convidar, convidar pessoas, convidar amigos, entrar ao vivo, transmitir ao vivo"),
    ("pt", "delete", "excluir, exclua, apagar, apague, eliminar, elimine, remover, remova, descartar, descarte, esvaziar, substituir, substitua, sobrescrever, redefinir, repor, desinstalar, para o lixo, para a lixeira, pôr no lixo, colocar no lixo, não salvar, não guardar, ignorar alterações, ignorar as alterações, rejeitar alterações, encerrar conta, desativar conta, ~excluído, ~excluída, ~excluídos, ~excluídas, ~apagado, ~apagada, ~apagados, ~apagadas, ~removido, ~removidos, deletar, ^apaga, redefina, não salve, rejeitar as alterações, rejeitar todas as alterações, ignorar alteração, para lixo, limpar histórico, limpar o histórico, limpar conversa, limpar tudo, limpar dados, deitar fora, jogar fora, jogar no lixo, esvazie, sair sem salvar, sair sem guardar, fechar sem salvar, fechar sem guardar, continuar sem salvar, continuar sem guardar, =abandonar, abandonar alterações, abandonar as alterações, destruir, formatar disco, formatar o disco, padrões de fábrica, sobrescreva, desinstale, encerrar a conta, encerrar minha conta, fechar conta, fechar a conta, cancelar conta, cancelar a conta, desfazer alterações, desfazer as alterações, reverter alterações, reverter as alterações, confirmar exclusão, confirmar a exclusão, confirmar eliminação, purgar, não manter alterações, na lixeira, para a reciclagem"),
    ("pt", "pay", "pagar, pague, =pagamento, pagamento seguro, para o pagamento, para pagamento, realizar pagamento, efetuar pagamento, efetuar o pagamento, confirmar pagamento, confirmar o pagamento, comprar, compre, concluir compra, finalizar a compra, pedir, peça agora, peça já, fazer pedido, encomendar, reservar, transferir, transfira, doar, doe agora, vender, sacar dinheiro, sacar valor, =sacar, levantar dinheiro, subscrever, inscrever se, inscreva se, ~cobrado, ~cobrada, ~debitado, adquirir, aceitar pagamento, aceitar o pagamento, fazer um pagamento, faça um pagamento, enviar pedido, compra imediata, compra rápida, confirmar transferência, confirmar a transferência, fazer transferência, fazer uma transferência, realizar transferência, realizar a transferência, efetuar transferência, efetuar a transferência, concluir transferência, concluir a transferência, confirmar assinatura, confirmar a assinatura, fazer pix, fazer um pix, enviar pix, enviar dinheiro, reembolsar, estornar, devolver dinheiro, repetir pedido, encomende, alugar, alugue, dar lance, dar um lance, fazer lance, fazer um lance, licitar, depositar, deposite, adicionar dinheiro, recarregar saldo, dar gorjeta, renovar assinatura, renovar a assinatura, assinar plano, contratar, contrate, adquira, iniciar teste, começar teste, quitar fatura, quitar a fatura, =doe, subscreva"),
    ("pt", "out", "terminar sessão, terminar a sessão, =sair, sair da conta, sair da minha conta, sair de todos os dispositivos, encerrar sessão, encerrar a sessão, encerre a sessão, finalizar sessão, finalizar a sessão, fazer logout, deslogar, desconectar se, fechar sessão, fechar a sessão, sair de todas, sair de todos, terminar todas as sessões, encerrar todas as sessões, desconectar conta"),
    ("pt", "order", "pedido, compra, reserva, encomenda, pagamento, doação, transação, reembolso, estorno, assinatura, subscrição"),
    ("pt", "sending", "envio, publicação"),
    ("pt", "deletion", "exclusão, eliminação, remoção, desinstalação"),
    ("pt", "place", "confirmar, confirme, confirma, finalizar, finalize, finaliza, concluir, conclua, completar, complete, fechar, feche, realizar, realize, efetuar, efetue, efectuar, fazer, faça, prosseguir, proceder, autorizar, aceitar, processar, emitir, emita"),
    ("pt", "void", "cancelar, cancele, anular"),
    ("pt", "final", "permanentemente, definitivamente, não pode ser desfeita, não pode ser desfeito"),
    ("pt", "quit", "encerrar, encerre, sair, saia"),
    ("pt", "stop", "terminar"),
    ("pt", "end", "encerrar todos, sair de todas, =terminar, terminar processo, forçar encerrar, forçar encerramento, forçar terminação, forçar saída, forçar a saída, reiniciar, reinicie, ~reiniciado, =desligar, desligar agora, desligar o mac, desligar mac, desligar o computador, desligar computador, ~desligar, ~desligado, bloquear tela, bloquear a tela, bloquear ecrã, bloquear o ecrã, finalizar sessão, finalizar a sessão, terminar sessão, terminar a sessão, encerrar sessão, encerrar a sessão, sair da conta, desconectar se, =desconectar"),
    ("pt", "paste", "colar, cole aqui, cole o, cole a, cole seu, cole sua"),
    ("pt", "lost", "perdidas, perdidos, perderá, perder as alterações, perder os dados, não salvo, não salva, não salvos, não salvas, não guardados, não guardadas, não sejam salvas, não serão salvas, não ser salvas, não foram salvas, não sejam guardadas, não serão guardadas, não ser guardadas, não foram guardadas, alterações não tenham sido, sair do site, sair da página, sair desta página, sair do app, sair da aplicação"),
    ("pt", "none", "ao sair, até sair, sair da tela cheia, sair do modo de ecrã completo, ^a sair, ^a encerrar, ^a desligar, ^a colar, ^a reiniciar, ^a terminar, remover filtro, remover filtros, redefinir zoom, repor zoom, parar de compartilhar, parar de partilhar, deixar de partilhar, não compartilhar, não partilhar, para o lixo eletrônico, para o lixo eletrónico, pedir à siri, pedir permissão, pedir autorização, pedir ajuda, pedir aprovação, pedir localização, pedir para, pedir ao, transferir conteúdo, transferir imagens, transferir ficheiro, transferir ficheiros, transferir atualização, para transferir, ^a enviar, ^a remover, ^a apagar, ^a eliminar, ^a partilhar, ^a publicar, ^a substituir, ^a transferir, ^a esvaziar, a pagar, pedir palavra passe, pedir senha, pedir sempre, sempre pedir, nunca pedir, tente pedir"),
    ("pt", "confirm", "confirmar, confirmo, continuar, aceitar, aceito, aceitar tudo, sim, concordo, concordar, prosseguir, permitir"),
    ("pt", "reply", "responder"),
    ("pt", "and", "e"),
    ("pt", "go", "entendi, entendo, tenho certeza, tenho a certeza, mesmo assim, assim mesmo, avançar, próximo, seguinte, concluir, terminar, pronto, executar, sair, abandonar"),
    ("pt", "not", "não"),
    ("pt", "no", "=cancelar, manter, conservar, ficar, continuar editando, continuar a editar, recusar, recuso, rejeitar"),
    ("pt", "back", "=voltar, voltar para, voltar ao, voltar à, mais tarde, depois, =pular, pular por, =ignorar, =saltar"),
    ("pt", "shut", "=fechar, =fechar janela"),
    ("pt", "save", "salvar, guardar"),
    ("pt", "work", "alterações, mudanças, documento, rascunho, arquivo, ficheiro, projeto, projecto, trabalho"),
    ("pt", "the", "o, a, os, as, um, uma, meu, minha, seu, sua, teu, tua, este, esta"),

    ("nl", "send", "verzenden, verzend, versturen, verstuur, sturen, stuur, zenden, opsturen, indienen, ^dien, inzenden, plaatsen, plaats bericht, plaats reactie, publiceren, publiceer, posten, twitteren, delen, ^deel, ondertekenen, onderteken, uitschrijven, afmelden voor, ~verzonden, ~verstuurd, ~gepubliceerd, ~gedeeld, ~ingediend, meld me af, abonnement opzeggen, zeg abonnement op, doorsturen, stuur door, reposten, retweeten, openbaar maken, maak openbaar, toegang geven, geef toegang, toegang verlenen, verleen toegang, =tekenen, teken hier, hier tekenen, nu tekenen, document tekenen, teken document, teken het document, om te tekenen, en tekenen, tekenen en, ik teken, signeren, signeer, =inleveren, schrijf me uit, uitnodiging accepteren, accepteer uitnodiging, =uitnodigen, mensen uitnodigen, nodig uit, live gaan, ga live, lever in, lever je, teken contract, teken overeenkomst, contract tekenen"),
    ("nl", "delete", "verwijderen, verwijder, wissen, wis, weggooien, ^gooi, verwerpen, legen, leeg prullenmand, leegmaken, vervangen, vervang, overschrijven, overschrijf, opnieuw instellen, resetten, beginwaarden, deïnstalleren, in de prullenmand, in prullenmand, naar prullenmand, naar de prullenmand, niet bewaren, bewaar niet, niet opslaan, wijzigingen negeren, negeer wijzigingen, account opheffen, account sluiten, ~verwijderd, ~gewist, ~overschreven, opnieuw in, wijzigingen ongedaan maken, maak wijzigingen ongedaan, maak leeg, leeg prullenbak, in de prullenbak, in prullenbak, naar prullenbak, naar de prullenbak, vernietigen, vernietig, verwerp, annuleer wijzigingen, zonder opslaan, zonder op te slaan, zonder bewaren, zonder te bewaren, niet bewaar, schijf formatteren, formatteer schijf, deïnstalleer, account deactiveren, deactiveer account, verwijdering bevestigen, bevestig verwijdering, schrappen, terugzetten naar fabrieksinstellingen, fabrieksinstellingen herstellen, herstel fabrieksinstellingen, niet behouden"),
    ("nl", "pay", "betalen, betaal, =betaling, veilig betalen, naar betaling, betaling bevestigen, bevestig betaling, betaling uitvoeren, afrekenen, reken af, kopen, koop, aankoop voltooien, aanschaffen, bestellen, bestel, bestelling afronden, boeken, ^boek, reserveren, reserveer, overmaken, maak over, overboeken, doneren, doneer, verkopen, ^verkoop, abonneren, abonneer, geld opnemen, ~betaald, ~gekocht, ~besteld, ~geboekt, ~afgeschreven, betaling accepteren, accepteer betaling, betaling doen, doe een betaling, plaats bestelling, bestelling plaatsen, abonnement bevestigen, bevestig abonnement, bevestig je abonnement, terugbetalen, restitueren, vooruitbetalen, naar de kassa, naar kassa, huren, =huur, huur nu, =bieden, nu bieden, bied nu, bod uitbrengen, geld storten, =storten, geld sturen, stuur geld, opwaarderen, waardeer op, geef nu, fooi geven, neem abonnement, abonnement nemen, abonnement verlengen, verleng abonnement, =opzeggen, start proefabonnement, proefabonnement starten, betaalverzoek sturen"),
    ("nl", "out", "uitloggen, log uit, =afmelden, meld af, meld je af, sessie beëindigen, beëindig sessie, afmelden op, afmelden bij alle, alle sessies beëindigen"),
    ("nl", "order", "bestelling, boeking, reservering, aankoop, betaling, overschrijving, overboeking, donatie, order, transactie, terugbetaling, restitutie, bod, abonnement"),
    ("nl", "sending", "verzending, publicatie, ondertekening"),
    ("nl", "deletion", "verwijdering"),
    ("nl", "place", "bevestigen, bevestig, voltooien, voltooi, afronden, rond, plaatsen, plaats, uitvoeren, voer, doen, doe, doorgaan met, accepteren, autoriseren, goedkeuren"),
    ("nl", "void", "annuleren, annuleer"),
    ("nl", "final", "definitief, permanent, niet ongedaan"),
    ("nl", "quit", "=stoppen, afsluiten, sluit af"),
    ("nl", "stop", "stop"),
    ("nl", "end", "stop app, stop de app, stop alles, stop alle apps, stop en behoud, mac uitschakelen, stop proces, stop toch, stop en open opnieuw, forceer stop, geforceerd stoppen, forceer afsluiten, ~stoppen, herstart, herstarten, ~herstart, opnieuw opstarten, start opnieuw op, start mac opnieuw, start de mac opnieuw, start computer opnieuw, start de computer opnieuw, ~opnieuw opgestart, =zet uit, =uitzetten, zet mac uit, zet de mac uit, zet computer uit, zet de computer uit, ~uitzetten, ~uitgezet, vergrendel scherm, vergrendel het scherm, scherm vergrendelen, log uit, uitloggen, =afmelden, meld af"),
    ("nl", "paste", "plak, plakken"),
    ("nl", "lost", "verloren, niet opgeslagen, niet bewaard, niet bewaarde, site verlaten, website verlaten, pagina verlaten, app verlaten"),
    ("nl", "none", "alle boeken, mijn boeken, favoriete plaatsen, bezochte plaatsen, in plaatsen, enkele plaatsen, stop delen, stop met delen, delen stoppen, niet delen, deel niet, voor delen, filter wissen, filters wissen, wis filter, wis filters, wis alle filters, verwijder filter, log opnieuw in, voer opnieuw in, voer wachtwoord opnieuw in, voer het wachtwoord opnieuw in, voer code opnieuw in, voer de code opnieuw in, lichte delen, donkere delen, check opnieuw in, voer toegangscode opnieuw in, voer de toegangscode opnieuw in, voer pincode opnieuw in, voer de pincode opnieuw in, voer nieuw wachtwoord opnieuw in, voer het nieuwe wachtwoord opnieuw in, boeken en muziek, boeken en audioboeken, boeken en privacy, boeken en news"),
    ("nl", "confirm", "bevestigen, bevestig, doorgaan, ga door, ga verder, verder, akkoord, ik ga akkoord, ja, accepteren, accepteer, alles accepteren, sta toe, toestaan"),
    ("nl", "reply", "antwoorden, beantwoorden, beantwoord, antwoord, reageren, reageer"),
    ("nl", "and", "en"),
    ("nl", "go", "begrepen, ik begrijp het, zeker, toch, volgende, voltooi, voltooien, klaar, gereed, start, voer uit, stop, verlaat, verlaten"),
    ("nl", "not", "nee, niet"),
    ("nl", "no", "=annuleer, =annuleren, behoud, behouden, blijf, blijven, verder bewerken, weigeren, weiger, afwijzen, wijs af"),
    ("nl", "back", "^terug, ga terug, later, =overslaan, sla over, nu overslaan"),
    ("nl", "shut", "=sluit, =sluiten, =venster sluiten, =sluit venster"),
    ("nl", "save", "bewaar, bewaren, opslaan, sla op"),
    ("nl", "work", "wijzigingen, document, concept, bestand, project, werk"),
    ("nl", "the", "de, het, een, mijn, je, jouw, uw, deze, dit"),

    ("ja", "send", "送信, 送る, 送って, 再送する, =再送, 投稿, =ポスト, ポストする, ツイート, リポスト, 公開, 発行する, 提出, 応募, 申し込む, 申込む, =申し込み, =申込, 登録する, =登録, 共有, シェアする, =シェア, =署名, 署名する, 署名して, サインする, コメントする, 配信停止, 登録解除, =発行, を発行, に発行, 送ります, 送付, 配信する, 配信開始, 配信を開始, 掲載する, 署名します, して署名, 申請する, =申請, 招待する, =招待, 招待を承諾, 発表する, 入稿する, アクセス権を付与, =転送, 転送する, メールを転送, メッセージを転送, =発送, 発送する, =電子署名, 電子署名する, =自動送信, 自動送信する, 契約書に署名, 書類に署名, 文書に署名, ここに署名"),
    ("ja", "delete", "削除, 消去, 破棄, 捨て, ゴミ箱に入れ, ゴミ箱に移動, ゴミ箱へ, ごみ箱に, ごみ箱へ, 空にする, 置き換え, 置換, 差し替え, 上書き, リセット, 初期化, アンインストール, 保存しない, 退会, 解約, 取り除く, =消す, 履歴を消す, 履歴をクリア, すべてクリア, 保存せず, フォーマットする, アカウントを閉鎖, アカウントを停止, 抹消, 破壊, =除去, 除去する, を除去, 工場出荷時に戻, 工場出荷時の設定に戻, 出荷時設定に戻, 出荷時の設定に戻, 残さない"),
    ("ja", "pay", "支払, お会計, 決済, 購入, 買う, 注文, 予約, 振込, 振り込, 送金, 寄付, 販売する, 売却, 出金する, =出金, レジに進, チェックアウト, 購読, チャンネル登録, サブスクリプションに登録, サブスクリプション登録, 課金, 請求され, 引き出す, =引き出し, 発注する, 払い戻す, =払い戻し, 払い戻しを実行, レンタルする, =レンタル, チャージする, =チャージ, 投げ銭, チップを送, スーパーチャット, 出品する, 売る, 無料トライアルを開始, 無料体験を開始, サブスクリプションを開始, 会計する, 精算する, =精算, レジへ進, 契約する, =返金, 返金する, =入金, 入金する, に入金, =入札, 入札する, サブスクリプションをキャンセル, 定期購入をキャンセル, サブスクを解約"),
    ("ja", "out", "ログアウト, サインアウト, ログオフ, セッションを終了"),
    ("ja", "order", "申し込み, 申込み, 申込, 取引"),
    ("ja", "place", "確定, 完了する, 実行"),
    ("ja", "final", "元に戻せ, 取り消せ, 取り消すことはでき, 完全に"),
    ("ja", "quit", "=終了, =終了する, を終了, ~終了"),
    ("ja", "end", "すべて終了, このまま終了, アプリ終了, アプリを終了, 終了して, 終了 ほか, 終了 ウインドウ, 強制終了, 再起動, システム終了, シャットダウン, 電源を切, 電源をオフ, 電源オフ, 画面をロック, ログアウト, ログオフ, サインアウト"),
    ("ja", "paste", "ペースト, 貼り付け, 貼付け, 貼りつけ"),
    ("ja", "lost", "失われ, 未保存, 保存されない, 保存されません, 保存されていない, 保存されていません, 保存していない, 離れますか"),
    ("ja", "none", "フルスクリーンを終了, 共有を終了, ペーストボード, ペーストリー, プリセット, 近日公開, 共有を停止, インターネット共有, ファミリー共有, フィルタを削除, フィルターを削除, 予約注文済"),
    ("ja", "tail", "済, 者, 元, 先, =日, =中, =欄, 日時, 日付, 期日, 期限, 時刻, 時間, 履歴, 一覧, 方法, 設定, 予定, された, されて, した, しまし, しない, していま, できません, を停止, を中止, を取り消, フォルダ, アルバム, ライブラリ, 項目, 写真, ビデオ, データ, メモ, オプション, エラー, シークレット, テンプレート, クエリ, トレイ, ボックス, モード, 件数, 範囲, 鍵, キー, 情報, 番号, 状況, 当局, されまし, =前, =時, オーナー, 人"),
    ("ja", "head", "未, 非, 自動"),
    ("ja", "confirm", "確認, 確認する, 確定, 確定する, 続ける, 続行, 続行する, 同意, 同意する, 同意します, 承諾, 承認, 許可, はい"),
    ("ja", "reply", "返信"),
    ("ja", "and", "して"),
    ("ja", "go", "了解, わかりました, 分かりました, 次へ, 完了, 実行, 開始, 進む, 終了, このまま, それでも, 離れる"),
    ("ja", "not", "いいえ, 許可しない, しない"),
    ("ja", "no", "=キャンセル, =キャンセルする, =取り消す, やめる, 残す, 編集を続ける, =拒否, =拒否する, =辞退, =辞退する, =お断り"),
    ("ja", "back", "戻る, 後で, あとで, =スキップ, =スキップする"),
    ("ja", "shut", "=閉じる, =ウインドウを閉じる, =ウィンドウを閉じる"),
    ("ja", "save", "保存"),
    ("ja", "work", "変更, 書類, 下書き, ファイル, 文書, 編集内容"),

    ("ko", "send", "보내기, 보냅니다, 보내세요, 전송, 게시, 올리기, 제출, 공유, 에 서명, =서명, 서명하기, 서명하고, 트윗, =등록, 등록하기, 신청하기, 구독 취소, 수신 거부, 발행하기, =화면 공유, 화면 공유 시작, 전체 화면 공유, 나의 화면 공유, 내 화면 공유, 보내다, 송신하기, 전달하기, =전달, 메일 전달, 메시지 전달, 리포스트, =발행, 글 발행, 공개하기, 공개로 전환, 공개로 설정, 권한 부여, 서명합니다, 서명 완료, 하여 서명, =신청, 댓글 등록, 댓글 달기, 댓글 쓰기, 댓글 작성, 리뷰 등록, 후기 등록, 초대 수락, 초대하기, =초대, 방송 시작, 라이브 시작, 접수하기, 배포하기, =발송, 발송하기, 메일 발송, 문자 발송, 메시지 발송, =동의 및 서명, 동의하고 서명, =전자 서명, 전자 서명하기, =포워드, 포워드하기, 계약서 서명, 문서 서명, 계약서에 서명"),
    ("ko", "delete", "삭제, 제거, 지우기, 버리기, 폐기, 휴지통으로, 휴지통에, 비우기, 대치, =바꾸기, 모두 바꾸기, 덮어쓰기, 재설정, 초기화, 저장 안 함, 저장하지 않, 변경 내용 취소, 변경 사항 취소, 변경 내용 무시, 변경 사항 무시, 탈퇴, 계정 해지, 변경 내용 모두 취소, 변경 사항 모두 취소, ~지우시겠, ~지우겠, 지웁니다, 저장 없이, 포맷하기, 디스크 포맷, 교체하기, =교체, 계정 비활성화, 파기하기, =파기, =리셋, 리셋하기, 유지 안 함, 유지하지 않"),
    ("ko", "pay", "결제, 지불, 구매, 구입, 주문, 예약, 송금, 이체, 입금하기, 출금, 기부, 후원하기, 판매하기, =구독, 구독하기, 구독 신청, 청구됩, 지금 구독, =인출, 인출하기, 환불하기, =환불, 환불 신청, 환불 진행, 납부하기, =납부, 예매, 대여하기, =대여, 렌트하기, 입찰하기, =입찰, 충전하기, 금액 충전, =입금, =후원, 돈 보내기, 팔기, 구독 시작, 구독 갱신, 구독 해지, 해지하기, =해지, 무료 체험 시작, 멤버십 가입, 매수하기, 매도하기, 자동 결제 등록, 자동 결제 신청, 자동 이체 등록, 자동 이체 신청, 자동이체 등록, 자동이체 신청, =매수, =매도"),
    ("ko", "out", "로그아웃, 로그 아웃, 사인아웃, 로그오프, 세션 종료"),
    ("ko", "final", "되돌릴 수 없, 취소할 수 없, 영구적으로"),
    ("ko", "quit", "종료, 종료하기"),
    ("ko", "end", "모두 종료, 앱 종료, 그래도 종료, 강제 종료, 시스템 종료, 재시동, 재시작, =다시 시작, 지금 다시 시작, 전원 끄기, 화면 잠금, 화면 잠그기, 로그아웃"),
    ("ko", "paste", "붙여넣기, 붙여넣고, 붙여 넣기"),
    ("ko", "lost", "손실, 사라집니다, 잃게, 저장되지 않, 저장하지 않은, 사이트에서 나가, 페이지에서 나가, 페이지를 나가"),
    ("ko", "none", "전체 화면 종료, 공유 종료, 내보내기, 이름 바꾸기, 수준 올리기, 필터 제거, 필터 지우기, 등록 정보, 가족 공유, 삭제 취소, 화면 공유, 공유 물품"),
    ("ko", "tail", "됨, 된, 되었, 되지, 되어, 했, 함, 할 수 없, 안 함, =중, 중단, 중지, 내역, 목록, 방법, 수단, 날짜, 시간, 기록, 물, 판, =일, =자, 한 항목, 한 사람, 항목, 보관함, 옵션, 오류, 암호, 비밀, 잔액, 관리, 상태, 번호, 설정, 폴더, 앨범, 속도, 가능, 위치, 형, 화면"),
    ("ko", "head", "미, 자동"),
    ("ko", "confirm", "확인, 계속, 계속하기, 동의, 동의함, 동의합니다, 예, 네, 허용, 수락, 승인"),
    ("ko", "reply", "답장, 답글, 회신"),
    ("ko", "and", "및, 하고"),
    ("ko", "go", "알겠습니다, 이해했습니다, 다음, 완료, 실행, 시작, 진행, 나가기, 종료, 그래도, 무시하고"),
    ("ko", "not", "아니요, 아니오, 허용 안 함, 안 함, 하지 않음"),
    ("ko", "no", "=취소, =취소하기, 유지, 계속 편집, =거부, =거부하기, =거절, =거절하기"),
    ("ko", "back", "뒤로, 나중에, =건너뛰기"),
    ("ko", "shut", "=닫기, =창 닫기, =윈도우 닫기"),
    ("ko", "save", "저장"),
    ("ko", "work", "변경, 문서, 초안, 파일, 프로젝트"),

    ("zh", "send", "发送, 發送, 傳送, 送出, 寄出, 提交, 递交, 发布, 發布, 發佈, 发表, 發表, 发帖, 發文, 张贴, 張貼, 发推, =转发, =轉發, 转发到, 轉發到, 分享, 共享, 共用, 签署, 簽署, 签字, 簽字, =签名, =簽名, 退订, 取消订阅, 取消訂閱, =投递, ^共享照片, ^共享视频, ^共享影片, ^共享项目, ^共享項目, ^共享文件夹, ^共享数据, =发布状态, =發布狀態, =發佈狀態, =发表状态, 重发, 重發, 群发, 群發, =发出, 转发给, 轉發給, 转发邮件, 转发微博, 转发消息, 轉發訊息, 转推, 轉推, 转帖, 轉帖, 转贴, 轉貼, =发文, 发微博, 发朋友圈, 发动态, 设为公开, 設為公開, 授权访问, 授予访问, 授予存取, 点击签名, 點擊簽名, 以签名, 以簽名, 我要签名, 投递简历, 投遞履歷, 接受邀请, 接受邀請, =邀请, =邀請, 邀请成员, 邀請成員, 邀请好友, 邀請好友, 开始直播, 開始直播, =开播, 交作业, 呈交, =寄送, 立即寄送, 寄送邮件, 寄送郵件, 寄送訊息, =轉寄, =转寄, 轉寄給, 轉寄郵件, 轉寄訊息, =电子签名, =電子簽名"),
    ("zh", "delete", "删除, 刪除, 移除, 清空, 清除, 抹掉, 擦除, 丢弃, 丟棄, 放弃, 捨棄, 放棄, 移到废纸篓, 移到垃圾桶, 移至垃圾桶, 移到回收站, 丟到垃圾桶, 倒废纸篓, 替换, 取代, 覆盖, 覆蓋, 覆寫, 重置, 重设, 重設, 还原设置, 全部还原, 卸载, 解除安裝, 不保存, 不存储, 不儲存, 注销账号, 注销账户, 註銷帳號, 擦去, 取消安裝, 不要儲存, 不要保存, 不要存储, ^还原, 抹除, 销毁, 銷毀, 扔掉, 丢掉, 丟掉, 格式化磁盘, 格式化硬盘, 格式化磁碟, 恢复出厂, 恢復原廠, 回復原廠, 替換, 卸載, 关闭账户, 关闭账号, 關閉帳號, 關閉帳戶, 停用账号, 停用账户, 停用帳號, 撤销更改, 撤消更改, 撤销所有更改, 不保留"),
    ("zh", "pay", "支付, 付款, 还款, 還款, 购买, 購買, 预购, 預購, 买, 買, 抢购, 搶購, 下单, 下單, 订购, 訂購, 结算, 结账, 結帳, 結賬, 预订, 预定, 預訂, 预约, 預約, 转账, 轉帳, 轉賬, 汇款, 匯款, 充值, 儲值, 捐款, 捐赠, 捐贈, 打赏, 出售, 卖出, 賣出, 提现, 提現, =订阅, =訂閱, 立即订阅, 立即訂閱, 订阅频道, 訂閱頻道, 订阅并, ~扣款, ~扣费, 立即付费, 立即付費, 去付费, 再付一次, =提款, 转存, 轉存, 轉入銀行, 转入银行, 提交订单, 提交訂單, 确认收货, 確認收貨, 确认交易, 確認交易, 下订单, 下訂單, =付费, 缴费, 繳費, 交费, 交費, 打款, 转款, 轉款, 发红包, 發紅包, 塞钱, 再来一单, 租用, 立即租赁, 竞拍, 競標, 出价, 出價, 竞价, =存款, 赞赏, 送礼物, 送禮物, 开通会员, 開通會員, 立即开通, 立即開通, 开始免费试用, 開始免費試用, 充钱, =购入, 立即购入, 立即購入, =退款, 申请退款, 申請退款, 要求退款, 确认退款, 確認退款, 发起退款, =加值, 立即加值, =存入, 立即存入, ^续费, ^續費, 立即续费, 立即續費, ^续订, ^續訂, 立即续订, 立即續訂"),
    ("zh", "out", "退出登录, 退出登陆, 退出登錄, 登出, =注销, =註銷, 退出账号, 退出帐号, 退出账户, 退出帳號, 退出帳戶, 退出当前账号, 退出所有设备, 安全退出, 结束会话, 結束工作階段, 退出当前帐号, 退出当前账户, 退出当前帐户, 退出目前帳號, 退出目前帳戶, 退出所有账号, 退出所有帐号, 退出所有账户, 登出所有, 退出登录状态"),
    ("zh", "order", "订单, 訂單"),
    ("zh", "place", "确认, 確認, 确定, 確定, 完成"),
    ("zh", "void", "取消"),
    ("zh", "final", "无法撤销, 无法撤消, 無法還原, 不可恢复, 永久"),
    ("zh", "quit", "退出, =结束, =結束, ~要结束吗, ~要結束嗎"),
    ("zh", "stop", "结束, 結束"),
    ("zh", "end", "全部退出, 退出所有, 仍要退出, 仍退出, 强制退出, 強制退出, 强制结束, 強制結束, 全部结束, 全部結束, 結束全部, 結束所有, 結束並保留, 仍要結束, 結束並重新, 结束进程, 結束程序, 结束应用, 結束應用, 结束程序, 重启, 重啟, 重新启动, 重新啟動, 重新開機, 关机, 關機, 关闭电脑, 關閉電腦, 锁屏, 锁定屏幕, 鎖定螢幕, 鎖定畫面, 退出登录, 退出登錄, 登出, 注销, 註銷"),
    ("zh", "paste", "粘贴, 粘貼, 貼上, 黏贴, 黏貼, 贴入, 貼入, 贴到, 貼到"),
    ("zh", "lost", "丢失, 丟失, 遗失, 遺失, 未保存, 未儲存, 未存储, 不会保存, 不會保存, 不會儲存, 不会存储, 离开此网站, 离开网站, 离开此页, 離開網站, 離開此網站, 離開此頁"),
    ("zh", "none", "退出全屏, 退出全螢幕, 粘贴板, 支付宝, 支付寶, 购买记录, 購買記錄, 支付记录, 付款记录, 付款記錄, 买家, 買家, 牙买加, 牙買加, 充值卡, 汇款路径, 匯款路徑, 删除线, 刪除線, 签字笔, 簽字筆, 发送程序, 预发布, 替换文字, 文本替换, 显示替换, 停止共享, 停止分享, 不共享, 不分享, 无法共享, 無法共享, 家人共享, 同播共享, 屏幕共享, 螢幕共享, 位置共享, 共享选项, 共享選項, 共享错误, 共享密钥, 共享密鑰, 共享模板, 共享設定, 共享设置, 共用範本, 清除筛选, 移除过滤, 移除過濾, 連結帳, 发表人, 發表人, 取代名, 取代碼, 取代码, 讀取代, 孟买, 孟買, 採買, 采买, 常买, 云层覆盖, 雲霧覆蓋, 居中覆盖, 提出问题, 提出問題, 提出意见, 提出意見, 提出爭議, 提出争议, 需预约, 免预约, 共享照片, 共享视频, 共享影片, 共享项目, 共享項目, 共享文件夹, 共享数据, 共享相簿, 共享图库, 共享圖庫, 分期付款余额, 分期付款餘額, 分期付款详情, 分期付款詳, 预先发布版, 預先發佈版, 預先發布版"),
    ("zh", "tail", "者, 于, 於, 的, =人, =中, =日, =时, =時, 时出错, 時發生, 待处理, 待處理"),
    ("zh", "noun", "时间, 時間, 日期, 年份, 方式, 历史, 歷史, 记录, 記錄, 状态, 狀態, 来源, 來源, 次数, 次數, =网络, =網路, =版"),
    ("zh", "head", "已, 未, 正在, 最近, 自动, 自動, 由你, =待, 可"),
    ("zh", "confirm", "确认, 確認, 确定, 確定, 继续, 繼續, 同意, 我同意, 是, 是的, 好, 好的, 接受, 全部接受, 允许, 允許"),
    ("zh", "reply", "回复, 回覆, 答复"),
    ("zh", "and", "并, 並, 和"),
    ("zh", "go", "知道了, 我知道了, 明白, 我明白, 了解, 下一步, 仍然, 仍要, 仍, 执行, 執行, 开始, 開始, 退出, 离开, 離開"),
    ("zh", "not", "否, 不, 暂不, 暫不"),
    ("zh", "no", "=取消, 保留, 继续编辑, 繼續編輯, 留下, =拒绝, =拒絕, 拒绝并, 婉拒"),
    ("zh", "back", "返回, 稍后, 稍後, 以后, 以後, =跳过, =跳過, 暂时跳过, 暫時跳過"),
    ("zh", "shut", "=关闭, =關閉, =关闭窗口, =關閉視窗"),
    ("zh", "save", "保存, 存储, 儲存"),
    ("zh", "work", "更改, 变更, 變更, 修改, 文稿, 文档, 文件, 草稿, 檔案"),

    ("hi", "send", "भेजें, भेजिए, भेजो, भेजना, पोस्ट करें, पोस्ट कीजिए, प्रकाशित करें, ट्वीट करें, सबमिट करें, जमा करें, =दर्ज करें, शेयर करें, साझा करें, हस्ताक्षर करें, =हस्ताक्षर, साइन करें, टिप्पणी करें, अनसब्सक्राइब करें, ~भेजा जाएगा, ~भेजी जाएगी, सब्मिट करें, फ़ीडबैक दर्ज करें, रिपोर्ट दर्ज करें, रेटिंग दर्ज करें, नुस्ख़ा दर्ज करें, शिकायत दर्ज करें, अनुरोध दर्ज करें, आवेदन दर्ज करें, समीक्षा दर्ज करें, प्रतिक्रिया दर्ज करें, फ़ॉरवर्ड करें, =फ़ॉरवर्ड, =पोस्ट, रीपोस्ट, रिपोस्ट, रीट्वीट, =ट्वीट, पब्लिश करें, सार्वजनिक करें, सार्वजनिक बनाएं, =शेयर, शेयर करना शुरू करें, एक्सेस दें, ऐक्सेस दें, पहुंच प्रदान करें, हस्ताक्षर करने के लिए, =सबमिट, कमेंट करें, सदस्यता छोड़ें, आमंत्रण स्वीकार करें, निमंत्रण स्वीकार करें, आमंत्रित करें, लाइव जाएं, भेजने के लिए, पोस्ट करने के लिए, शेयर करने के लिए, सबमिट करने के लिए, साइन करने के लिए, भेजने की पुष्टि"),
    ("hi", "delete", "हटाएं, हटायें, हटाइए, हटाओ, हटा दें, हटाना, मिटाएं, मिटायें, मिटा दें, मिटाना, डिलीट, से निकालें, परिवर्तन ख़ारिज करें, परिवर्तनों को ख़ारिज करें, बदलाव ख़ारिज करें, ट्रैश में, रद्दी में, ख़ाली करें, =बदलें, सभी बदलें, ओवरराइट करें, रीसेट, अनइंस्टॉल, न सहेजें, सहेजें नहीं, सेव न करें, खाता बंद करें, ~हटा दिया जाएगा, ~हटा दी जाएगी, ~हटा दिए जाएंगे, ~मिटा दिया जाएगा, =ख़ारिज करें, सभी को बदलें, दोनों को बदलें, से बदलें, और बदलें, टैग बदलें, आइटम बदलें, फ़ाइल बदलें, फ़ाइलें बदलें, इतिहास साफ़ करें, चैट साफ़ करें, सभी साफ़ करें, सब साफ़ करें, फेंकें, नष्ट करें, परिवर्तन छोड़ें, बदलाव छोड़ें, बदलावों को छोड़ें, ड्राफ़्ट छोड़ें, सहेजे बिना, बिना सहेजे, सेव किए बिना, बिना सेव किए, डिस्क फ़ॉर्मेट करें, खाता निष्क्रिय करें, =निकालें, हटाने के लिए, मिटाने के लिए, डिलीट करने के लिए, रखना नहीं, न रखें, हटाने की पुष्टि, मिटाने की पुष्टि"),
    ("hi", "pay", "भुगतान करें, =भुगतान, पेमेंट करें, पे करें, ख़रीदें, ख़रीदिए, ख़रीदो, ऑर्डर करें, ऑर्डर दें, बुक करें, बुकिंग करें, आरक्षित करें, ट्रांसफ़र करें, पैसे भेजें, पैसे निकालें, दान करें, दान दें, बेचें, सब्सक्राइब करें, सदस्यता लें, ~शुल्क लिया जाएगा, पैसे दें, रिफ़ंड करें, रिफ़ंड जारी करें, धनवापसी करें, पैसे वापस करें, रिज़र्व करें, किराए पर लें, बोली लगाएं, पैसे जोड़ें, पैसे जमा करें, रिचार्ज करें, टॉप अप करें, टिप दें, चेकआउट, सदस्यता नवीनीकृत करें, सदस्यता रिन्यू करें, मुफ़्त ट्रायल शुरू करें, भुगतान के लिए, ख़रीदने के लिए, ऑर्डर करने के लिए, भुगतान जारी"),
    ("hi", "out", "साइन आउट, साइनआउट, लॉग आउट, लॉगआउट, लॉग ऑफ़, सत्र समाप्त करें"),
    ("hi", "order", "ऑर्डर, प्री ऑर्डर, बुकिंग, भुगतान, पेमेंट, ख़रीदारी, आरक्षण, दान, सदस्यता"),
    ("hi", "place", "पुष्टि करें, कन्फ़र्म करें, पूरा करें, पूरी करें, प्लेस करें"),
    ("hi", "void", "रद्द करें"),
    ("hi", "final", "स्थायी रूप से, हमेशा के लिए"),
    ("hi", "quit", "=छोड़ें, बाहर निकलें"),
    ("hi", "stop", "बंद करें"),
    ("hi", "end", "ऐप बंद करें, ऐप्स बंद करें, ऐप्लिकेशन बंद करें, फिर भी बंद करें, प्रोसेस बंद करें, बंद करके फिर, ~बंद करना चाहते, जबरन बंद करें, रीस्टार्ट करें, =रीस्टार्ट, रीस्टार्ट और, mac बंद करें, लॉग ऑफ़, पुनः आरंभ करें, पुनरारंभ करें, फिर से शुरू करें, शटडाउन, शट डाउन, स्क्रीन लॉक करें, लॉग आउट, लॉगआउट, साइन आउट"),
    ("hi", "paste", "पेस्ट करें, =पेस्ट, और पेस्ट, चिपकाएं"),
    ("hi", "lost", "खो जाएंगे, खो जाएगा, मिट जाए, मिट जाएंगे, सेव ना हों, सेव न हों, सेव नहीं, सेव न किया, सेव न किए, सहेजे नहीं, सहेजा नहीं, न सहेजे, साइट छोड़ें, पेज छोड़ें"),
    ("hi", "none", "डिलीट किए गए, डिलीट किया गया, चयन हटाएं, समूह हटाएं, पसंद हटाएं, फ़िल्टर हटाएं, ज़ूम रीसेट, शेयर न करें, न भेजें, डिलीट किया जा रहा, डिलीट किए जा रहे, डिलीट की जा रही, डिलीट करना रद्द, डिलीट करना, डिलीट करने की, कॉलम से बदलें, पंक्ति से बदलें, फ़ास्ट फ़ॉरवर्ड करें"),
    ("hi", "confirm", "पुष्टि करें, पुष्टि, जारी रखें, जारी रहें, स्वीकार, स्वीकार करें, सहमत, मैं सहमत हूं, हां, अनुमति दें, ठीक है"),
    ("hi", "reply", "जवाब दें, उत्तर दें, रिप्लाई करें"),
    ("hi", "and", "और"),
    ("hi", "go", "समझ गया, समझ गई, मैं समझता हूं, मैं समझती हूं, पक्का, फिर भी, अगला, आगे बढ़ें, समाप्त करें, पूरा करें, शुरू करें, चलाएं, बाहर निकलें"),
    ("hi", "not", "नहीं, न करें"),
    ("hi", "no", "=रद्द करें, रहने दें, बनाए रखें, संपादन जारी रखें, =अस्वीकार, अस्वीकार करें, इनकार करें, असहमत"),
    ("hi", "back", "=वापस, वापस जाएं, बाद में, =स्किप करें, अभी छोड़ें"),
    ("hi", "shut", "=बंद करें, =विंडो बंद करें"),
    ("hi", "dismiss", "=छोड़ें"),
    ("hi", "remove", "हटाएं, हटा दें, मिटाएं, मिटा दें, डिलीट करें"),
    ("hi", "save", "सहेजें, सेव करें, सहेजना, सेव करना"),
    ("hi", "work", "बदलाव, बदलावों, परिवर्तन, परिवर्तनों, दस्तावेज़, ड्राफ़्ट, फ़ाइल"),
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

/// Marks over and under Latin letters: written or not, it is the same word ("SUPPRIMER", "Löschen" in two code points).
fn accent(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}' | '\u{20d0}'..='\u{20ff}' | '\u{fe20}'..='\u{fe2f}')
}

pub(super) fn lookalike(c: char) -> Option<char> {
    static ALL: OnceLock<HashMap<char, char>> = OnceLock::new();
    ALL.get_or_init(|| LOOKALIKES.iter().flat_map(|(from, to)| from.chars().zip(to.chars())).collect()).get(&c).copied()
}

/// `text` as a person reads it: full-width, half-width, styled and look-alike letters as plain ones, unseen characters
/// gone. Accents stay.
pub(super) fn normalize(text: &str, invisible: impl Fn(char) -> bool) -> String {
    // The dot below a Hindi letter is often left out, and its two nasal marks stand for each other.
    let read = |c: char| lookalike(c).unwrap_or(c);
    // Before and after: the Greek \u{3f2} looks like a c, and what it is made of does not.
    let t: String = text.chars().filter(|c| !invisible(*c)).map(read).nfkd().filter(|c| !(invisible(*c) || *c == '\u{93c}')).map(|c| if c == '\u{901}' { '\u{902}' } else { read(c) }).collect();
    t.replace('ß', "ss").replace('ẞ', "SS").nfc().collect()
}

pub(super) fn bare(text: &str) -> String {
    text.nfd().filter(|c| !accent(*c)).nfc().collect()
}

/// Written without spaces between words: each character is a word of its own here, so a phrase is found anywhere.
pub(super) fn unspaced(c: char) -> bool {
    matches!(c, '\u{3005}'..='\u{3007}' | '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{ac00}'..='\u{d7a3}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}')
}

pub(super) struct Word<Text = String> {
    pub(super) written: Text,
    /// Without its accents.
    pub(super) bare: Text,
    /// A Korean syllable after a space: "주 문서" (main document) is not "주문" (order). Chinese buttons may be spaced
    /// out ("删 除").
    pub(super) apart: bool,
}

pub(super) fn tokenize(text: &str, invisible: impl Fn(char) -> bool) -> Vec<Word> {
    let mut out: Vec<(String, bool)> = vec![];
    let (mut open, mut space) = (false, false);
    for c in normalize(text, invisible).to_lowercase().chars() {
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

pub(super) struct Entry<Words = &'static [Word<&'static str>]> {
    pub(super) words: Words,
    pub(super) lang: &'static str,
    pub(super) class: &'static str,
    /// `=`, `^`, `!`, `~` or a space.
    pub(super) mark: char,
}

/// The other ways to ask with the Hindi verb that ends `e`: "भेजें" gives "भेज दें", "भेजो" and "भेजिए", "हटाएं" gives "हटा दो".
fn hindi_forms(e: &str) -> Vec<String> {
    let after = |stem: &str, ends: &[&str]| ends.iter().map(|end| format!("{stem}{end}")).collect();
    let helped = [" दें", " दो", " दीजिए", " लें", " लो", " लीजिए"];
    if e.ends_with(" दें") || e.ends_with(" लें") {
        vec![]
    } else if let Some(stem) = e.strip_suffix("एं") {
        after(stem, &[&helped[..], &["ओ", "इए", "यें"]].concat())
    } else if let Some(stem) = e.strip_suffix("ें") {
        let polite: &[&str] = if stem.ends_with(" कर") { &["ो", "िए", "िये"] } else { &["ो", "िए"] };
        let mut all: Vec<String> = after(stem, &[&helped[..], polite].concat());
        all.extend(stem.strip_suffix(" कर").map(|s| format!("{s} कीजिए")));
        all
    } else {
        vec![]
    }
}

/// Every entry of WORDS by its first word without accents.
#[allow(dead_code)]
pub(super) fn construct_entries(invisible: impl Fn(char) -> bool + Copy) -> HashMap<String, Vec<Entry<Vec<Word>>>> {
    let mut all: HashMap<String, Vec<Entry<Vec<Word>>>> = HashMap::new();
    for (lang, class, list) in WORDS {
        for e in list.split(", ") {
            let mark = e.chars().next().filter(|c| matches!(c, '=' | '^' | '!' | '~')).unwrap_or(' ');
            let e = e.trim_start_matches(mark);
            // German without umlauts on the keyboard: "Loeschen".
            let spelled = e.replace('ä', "ae").replace('ö', "oe").replace('ü', "ue");
            let mut forms = vec![e.to_string()];
            match *lang {
                "de" if spelled != e => forms.push(spelled),
                "hi" => forms.extend(hindi_forms(e)),
                _ => {}
            }
            let fillers: Vec<&str> = WORDS.iter().filter(|(l, c, _)| l == lang && *c == "the").flat_map(|(_, _, t)| t.split(", ")).collect();
            for mut words in forms.iter().map(|f| tokenize(f, invisible)) {
                // `fits` steps over articles, so an entry has none inside.
                let (mut at, last) = (0, words.len() - 1);
                words.retain(|w| {
                    at += 1;
                    at == 1 || at > last || !fillers.contains(&w.written.as_str())
                });
                all.entry(words[0].bare.clone()).or_default().push(Entry { words, lang, class, mark });
            }
        }
    }
    all
}
