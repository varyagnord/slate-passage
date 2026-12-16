-- Only fill missing translations of the exact reviewed source revisions.
WITH edition(path, lang, revision, title, summary, body) AS (VALUES
('/blog/opencart-product-photo-crop', 'en', '8a6779cd9ba21fbe22d3575e9ae1b391',
'Why does OpenCart crop product photos in the catalogue?',
'The product page shows the whole box, but the category page cuts off the top. Find out where the crop happens and test the fix before you process the entire photo library.',
$body$<h2>Open the image the catalogue actually uses</h2>
<p>Pick one affected product. Take screenshots of the category and product pages at the same browser width. Then open the category image in a new tab. If the theme offers several sizes, use your browser’s developer tools to find the file it actually loaded.</p>
<p>Can you see the whole box in the new tab? Start with the way the theme fits the image into its frame. If the file itself is missing an edge, check how the thumbnail was generated. Keep the original unchanged until you know where the crop happens.</p>
<h2>Try one photograph</h2>
<p>Imagine a square photo measuring 1,200 × 1,200 pixels. The catalogue gives it a frame of 400 × 300 pixels. To fill that frame without distortion, the browser scales the square to 400 × 400. That leaves 100 pixels outside the frame. If the image is centred, you lose 50 pixels at the top and 50 at the bottom.</p>
<p>On a test copy of the store, add a thin border and corner marks to the photo. If the marks disappear only in the product grid, compare the category page, search results and recommendations.</p>
<h2>Decide what the customer needs to see</h2>
<p>For packaging with a label, keep every edge visible. If the image has a defined width and height, try applying object-fit: contain to the image in developer tools. Some empty space at the sides is usually a fair trade for a readable model number.</p>
<p>A lifestyle shot may have room to crop the background. Check that the product stays in view as the card gets narrower. If the theme uses a background image, applying object-fit to its container will have no effect.</p>
<h2>Before rebuilding the whole library</h2>
<p>Test a tall bottle, a wide box and a small object on a white background. Compare a phone and a desktop screen. If a template change fixes the problem, keep the originals. If the thumbnail generator is at fault, start with one category and make sure you can restore the old settings.</p>$body$),
('/blog/opencart-supplier-prices', 'es', '6080dd610e5b17e32214760d641c50a8',
'El proveedor cambió los precios y OpenCart sigue mostrando los anteriores. Prueba la importación con cinco filas',
'Antes de actualizar todo el catálogo, comprueba cómo trata el módulo las celdas vacías, las referencias duplicadas y los ceros iniciales. Basta con un archivo pequeño y una copia de la tienda.',
$body$<p>Conserva el archivo original del proveedor. Exporta por separado los datos actuales de los productos que vas a comprobar. Guarda los identificadores, la moneda y las promociones vigentes. Si el precio que ve el cliente difiere del precio base, tendrás que comparar ambos después de la importación.</p>
<h2>Prepara cinco filas</h2>
<p>En la primera, usa una referencia conocida, A-101, con un precio nuevo de 1250. Será tu producto de control. Anota el precio anterior para distinguir una actualización correcta de una fila omitida.</p>
<p>En la segunda, escribe la referencia 00072. Abre el archivo en un editor de texto y comprueba que conserva los ceros. Al importarlo en una hoja de cálculo, asigna a esa columna el formato de texto.</p>
<p>En la tercera fila deja vacío el precio de B-207. En la cuarta escribe 0 como precio de C-308. Para el proveedor, una celda vacía puede significar que el precio sigue igual y un cero que debes consultarlo. Aclara ambos casos antes de empezar. En la primera prueba conviene omitir esas dos filas y anotarlas en el informe.</p>
<p>En la quinta fila repite A-101 con otro precio, por ejemplo 1520. Así sabrás si el módulo avisa del conflicto. Si una fila sobrescribe otra sin avisar, el resultado dependerá del orden. Separa esas referencias duplicadas al preparar el archivo.</p>
<h2>Relaciona las columnas con los campos de la tienda</h2>
<p>En la copia de la tienda, comprueba que has elegido el identificador que usa el proveedor para distinguir los productos. El modelo y la referencia pueden ocupar campos distintos. Revisa el delimitador, el separador decimal, la moneda y el margen aplicado a un producto conocido.</p>
<p>Si el proveedor envía el precio de compra, aplica la regla de cálculo acordada antes de guardarlo como precio de venta. Calcula a mano el resultado esperado para un producto y compáralo con la vista previa.</p>
<h2>Haz la prueba dos veces</h2>
<p>Importa el archivo en la copia y revisa el registro y las fichas de producto. Vuelve a importar el mismo archivo. Con los mismos datos, el módulo debería conservar los precios sin volver a aplicar el margen ni duplicar los productos.</p>
<p>Antes de usar la lista completa, intenta restaurar los valores guardados. Si falla la recuperación de cinco filas, corrige el procedimiento ahora. Te ahorrarás buscar los precios antiguos entre correos después de actualizar todo el catálogo.</p>$body$))
INSERT INTO public_locale_texts(on_docs,path,lang,revision,title,summary,body_html,fields,updated_at)
SELECT false,e.path,e.lang,e.revision,e.title,e.summary,e.body,'{}'::jsonb,now()
FROM edition e JOIN translated_locale_inputs i ON i.path=e.path AND NOT i.on_docs
WHERE i.source_lang='ru' AND md5(i.content::text)=e.revision
ON CONFLICT(on_docs,path,lang) DO NOTHING;

INSERT INTO public_locale_texts(on_docs,path,lang,revision,title,summary,body_html,fields,updated_at)
SELECT false,path,'kk',md5(content::text),
'OpenCart каталогында тауар суретінің шеті неге қиылып қалады?',
'Тауар бетінде қорап толық көрінеді, ал санат бетінде жоғарғы жағы көрінбейді. Суреттің қай кезде қиылатынын анықтап, барлық фотосуретті өңдемес бұрын біреуін түзетіп көрейік.',
$body$<h2>Каталогта көрсетілген суретті ашыңыз</h2>
<p>Суреті дұрыс көрінбейтін бір тауарды таңдаңыз. Браузер терезесінің енін өзгертпей, санат пен тауар беттерінің скриншотын түсіріңіз. Содан кейін санаттағы суретті бөлек қойындыда ашыңыз. Тақырып үлгісінде суреттің бірнеше өлшемі болса, браузердің әзірлеуші құралдарынан нақты қай файл жүктелгенін қараңыз.</p>
<p>Бөлек қойындыда қорап толық көріне ме? Алдымен үлгі суретті жақтауға қалай сыйғызатынын тексеріңіз. Файлдың өзінде суреттің шеті жоқ болса, кішірейтілген нұсқаның қалай жасалғанын қараңыз. Сурет қай кезде қиылатынын анықтағанша түпнұсқаны өзгертпеңіз.</p>
<h2>Бір фотосуретпен сынап көріңіз</h2>
<p>Мысалы, шаршы суреттің өлшемі 1200 × 1200 пиксель. Каталогта оған 400 × 300 пиксель орын бөлінген. Жақтауды толық толтыру үшін суреттің пропорциясын сақтап, оны 400 × 400 пиксельге дейін кішірейткенде биіктігі бойынша 100 пиксель артық қалады. Сурет ортаға тураланса, үстінен де, астынан да 50 пиксель көрінбейді.</p>
<p>Дүкеннің сынақ көшірмесінде суретті жіңішке сызықпен жиектеп, бұрыштарына белгі қойыңыз. Белгілер тауарлар торында ғана жоғалса, санаттағы, іздеу нәтижелеріндегі және ұсыныстар бөліміндегі көріністі салыстырыңыз.</p>
<h2>Сатып алушыға қай бөлігі маңызды?</h2>
<p>Қаптамада жазу болса, барлық шетін сақтаған жөн. Суреттің ені мен биіктігі берілсе, браузер құралдарында суреттің өзіне object-fit: contain қасиетін қолданып көріңіз. Екі жағында бос орын қалуы мүмкін. Есесіне сатып алушы заттаңбадағы модель атауын толық оқи алады.</p>
<p>Тауарды айналасымен бірге түсіргенде фонның бір бөлігін қиюға болады. Карточка тарылғанда негізгі заттың кадрда қалатынын тексеріңіз. Сурет фон ретінде берілсе, контейнерге object-fit қасиетін қолдану көмектеспейді.</p>
<h2>Барлық суретті қайта өңдеуге асықпаңыз</h2>
<p>Биік құты, жалпақ қорап және ақ фонда түсірілген шағын зат қалай көрінетінін телефон мен компьютерде салыстырыңыз. Үлгіні түзету жеткілікті болса, түпнұсқаларды сол күйінде қалдырыңыз. Қате суретті кішірейту кезінде туындаса, бір санаттан бастап, бұрынғы баптауларды қалай қалпына келтіретініңізді алдын ала тексеріңіз.</p>$body$,
'{}'::jsonb,now() FROM translated_locale_inputs WHERE NOT on_docs AND source_lang='ru'
AND path='/blog/opencart-product-photo-crop' AND md5(content::text)='8a6779cd9ba21fbe22d3575e9ae1b391'
ON CONFLICT(on_docs,path,lang) DO NOTHING;
