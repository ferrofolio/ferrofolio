import {
  useEffect,
  useMemo,
  useState,
  useCallback,
  useRef,
  type ReactNode,
} from "react"
import { motion, AnimatePresence } from "framer-motion"
import {
  AlertTriangle,
  ArrowLeftRight,
  Check,
  ChevronDown,
  ChevronUp,
  Download,
  FileText,
  FileUp,
  Info,
  Plus,
  PlusCircle,
  LayoutTemplate,
  Sparkles,
  TrendingUp,
  X,
} from "lucide-react"
import { useI18n } from "@/i18n"
import { useAppContext } from "@/context/AppContext"
import { useFinancialData } from "@/context/FinancialDataContext"
import {
  getTemplates,
  getTemplateFields,
  createTemplate,
  updateTemplate as updateTemplateRequest,
  deleteTemplate as deleteTemplateRequest,
  exportFile,
  suggestTemplateFields,
} from "@/services/api"
import { useFileImportJob } from "@/context/FileImportJobContext"
import { AIImportSettingsCard } from "@/components/import/AIImportSettingsCard"
import { CollapsibleNotes } from "@/components/import/CollapsibleNotes"
import { isImageFile } from "@/lib/aiImageUpload"
import {
  EntityType,
  FileFormat,
  ImportResultCode,
  NumberFormat,
  TemplateType,
  type AIImportMetadata,
  type Feature,
  type ImportError,
  ImportErrorType,
  type Template,
  type TemplateCreatePayload,
  type TemplateFieldsSuggestion,
  type TemplateUpdatePayload,
  type TemplateFeatureDefinition,
  type EphemeralTemplateFieldPayload,
  type FileExportRequest,
  type FileImportRequest,
  type ImportedData,
} from "@/types"
import { ApiErrorException } from "@/utils/apiErrors"
import { cn } from "@/lib/utils"
import { ErrorDetailsDialog } from "@/components/ui/ErrorDetailsDialog"
import { Button } from "@/components/ui/Button"
import { LoadingSpinner } from "@/components/ui/LoadingSpinner"
import {
  Card,
  CardContent,
  CardFooter,
  CardHeader,
  CardTitle,
} from "@/components/ui/Card"
import { Badge } from "@/components/ui/Badge"
import { Input } from "@/components/ui/Input"
import { Label } from "@/components/ui/Label"
import {
  MultiSelect,
  type MultiSelectOption,
} from "@/components/ui/MultiSelect"
import {
  Popover,
  PopoverTrigger,
  PopoverContent,
} from "@/components/ui/Popover"
import { Switch } from "@/components/ui/Switch"
import { DatePicker } from "@/components/ui/DatePicker"
import { PageTabs, type PageTab } from "@/components/ui/PageTabs"
import { Tabs, TabsContent } from "@/components/ui/Tabs"
import { format, subDays, subMonths } from "date-fns"
import { EntitySelector } from "@/components/EntitySelector"
import { ProductType, type EntitiesPosition } from "@/types/position"
import {
  getIconForAssetType,
  getIconForProductType,
} from "@/utils/dashboardUtils"
import {
  TemplateManagerDialog,
  featureIcons,
  type TemplateCreatePreset,
} from "@/components/templates/TemplateManagerDialog"
import {
  FileImportPreviewDialog,
  type FileImportPreviewStrings,
} from "@/components/FileImportPreviewDialog"

const EDGE_CARD =
  "-mx-6 rounded-none border-x-0 md:mx-0 md:rounded-lg md:border-x"

const PRIMARY_FILE_EXPORT_FEATURES: Feature[] = ["TRANSACTIONS", "POSITION"]
const SECONDARY_FILE_EXPORT_FEATURES: Feature[] = [
  "AUTO_CONTRIBUTIONS",
  "HISTORIC",
]
const FILE_EXPORT_FEATURES: Feature[] = [
  ...PRIMARY_FILE_EXPORT_FEATURES,
  ...SECONDARY_FILE_EXPORT_FEATURES,
]

const getDefaultTransactionsExportRange = (referenceDate = new Date()) => ({
  from: format(subMonths(referenceDate, 6), "yyyy-MM-dd"),
  to: format(referenceDate, "yyyy-MM-dd"),
})

const FILE_IMPORT_FEATURES: Feature[] = ["TRANSACTIONS", "POSITION"]

const NUMBER_FORMAT_OPTIONS: NumberFormat[] = [
  NumberFormat.ENGLISH,
  NumberFormat.EUROPEAN,
]

type ImportErrorsContext = "preview" | "import"

const AVAILABLE_POSITION_OPTIONS = [
  ProductType.ACCOUNT,
  ProductType.CARD,
  ProductType.LOAN,
  ProductType.FUND,
  ProductType.STOCK_ETF,
  ProductType.FACTORING,
  ProductType.CRYPTO,
  ProductType.DEPOSIT,
  ProductType.REAL_ESTATE_CF,
] as const

const AVAILABLE_TRANSACTION_PRODUCTS = [
  ProductType.ACCOUNT,
  ProductType.STOCK_ETF,
  ProductType.FUND,
  ProductType.FUND_PORTFOLIO,
  ProductType.FACTORING,
  ProductType.REAL_ESTATE_CF,
  ProductType.DEPOSIT,
  ProductType.CRYPTO,
] as const

const AVAILABLE_HISTORIC_PRODUCTS = [
  ProductType.REAL_ESTATE_CF,
  ProductType.FACTORING,
] as const

const AVAILABLE_IMPORT_POSITION_OPTIONS = [
  ProductType.ACCOUNT,
  ProductType.CARD,
  ProductType.LOAN,
  ProductType.FUND,
  ProductType.STOCK_ETF,
  ProductType.FACTORING,
  ProductType.DEPOSIT,
  ProductType.REAL_ESTATE_CF,
] as const

const AVAILABLE_IMPORT_TRANSACTION_PRODUCTS = [
  ProductType.ACCOUNT,
  ProductType.STOCK_ETF,
  ProductType.FUND,
  ProductType.FUND_PORTFOLIO,
  ProductType.FACTORING,
  ProductType.REAL_ESTATE_CF,
  ProductType.DEPOSIT,
  ProductType.CRYPTO,
] as const

const FEATURE_PRODUCT_MAP: Record<Feature, readonly ProductType[]> = {
  POSITION: AVAILABLE_POSITION_OPTIONS,
  AUTO_CONTRIBUTIONS: [],
  TRANSACTIONS: AVAILABLE_TRANSACTION_PRODUCTS,
  HISTORIC: AVAILABLE_HISTORIC_PRODUCTS,
}

const getImportEntityTypes = (product?: string | null): EntityType[] =>
  product === ProductType.CRYPTO
    ? [EntityType.FINANCIAL_INSTITUTION, EntityType.CRYPTO_EXCHANGE]
    : [EntityType.FINANCIAL_INSTITUTION]

const FILE_EXPORT_FORMATS: FileFormat[] = [
  FileFormat.CSV,
  FileFormat.TSV,
  FileFormat.XLSX,
]

type FileExportDateFormatPresetKey =
  "ISO" | "DMY_SLASH" | "MDY_SLASH" | "DMY_DASH"

type FileExportDateFormatPreset = FileExportDateFormatPresetKey | "CUSTOM"

const FILE_EXPORT_DATE_FORMAT_PRESETS: ReadonlyArray<{
  key: FileExportDateFormatPresetKey
  labelKey: "iso" | "dmySlash" | "mdySlash" | "dmyDash"
  value: string
}> = [
  { key: "ISO", labelKey: "iso", value: "" },
  { key: "DMY_SLASH", labelKey: "dmySlash", value: "%d/%m/%Y" },
  { key: "MDY_SLASH", labelKey: "mdySlash", value: "%m/%d/%Y" },
  { key: "DMY_DASH", labelKey: "dmyDash", value: "%d-%m-%Y" },
]

type FileExportDatetimeFormatPresetKey =
  "ISO" | "YMD_SPACE" | "DMY_SLASH" | "MDY_SLASH" | "DMY_DASH"

type FileExportDatetimeFormatPreset =
  FileExportDatetimeFormatPresetKey | "CUSTOM"

const FILE_EXPORT_DATETIME_FORMAT_PRESETS: ReadonlyArray<{
  key: FileExportDatetimeFormatPresetKey
  labelKey: "iso" | "ymdSpace" | "dmySlash" | "mdySlash" | "dmyDash"
  value: string
}> = [
  { key: "ISO", labelKey: "iso", value: "" },
  { key: "YMD_SPACE", labelKey: "ymdSpace", value: "%Y-%m-%d %H:%M:%S" },
  { key: "DMY_SLASH", labelKey: "dmySlash", value: "%d/%m/%Y %H:%M:%S" },
  { key: "MDY_SLASH", labelKey: "mdySlash", value: "%m/%d/%Y %H:%M:%S" },
  { key: "DMY_DASH", labelKey: "dmyDash", value: "%d-%m-%Y %H:%M:%S" },
]

const POSITION_DATE_FIELDS_BY_PRODUCT: Partial<
  Record<ProductType, readonly string[]>
> = {
  [ProductType.LOAN]: ["creation", "maturity", "next_payment_date"],
  [ProductType.DEPOSIT]: ["maturity"],
  [ProductType.FACTORING]: ["maturity"],
  [ProductType.REAL_ESTATE_CF]: ["maturity", "extended_maturity"],
}

const POSITION_DATETIME_FIELDS_BY_PRODUCT: Partial<
  Record<ProductType, readonly string[]>
> = {
  [ProductType.DEPOSIT]: ["creation"],
  [ProductType.FACTORING]: ["start", "last_invest_date"],
  [ProductType.REAL_ESTATE_CF]: ["start", "last_invest_date"],
}

const HISTORIC_DATE_FIELDS_BY_PRODUCT: Partial<
  Record<ProductType, readonly string[]>
> = {
  [ProductType.FACTORING]: ["maturity"],
  [ProductType.REAL_ESTATE_CF]: ["maturity", "extended_maturity"],
}

const HISTORIC_DATETIME_FIELDS = [
  "last_invest_date",
  "last_tx_date",
  "effective_maturity",
] as const

const TRANSACTION_DATETIME_FIELDS_BY_PRODUCT: Partial<
  Record<ProductType, readonly string[]>
> = {
  [ProductType.STOCK_ETF]: ["date", "order_date"],
  [ProductType.FUND]: ["date", "order_date"],
  [ProductType.CRYPTO]: ["date", "order_date"],
  [ProductType.ACCOUNT]: ["date"],
  [ProductType.FUND_PORTFOLIO]: ["date"],
  [ProductType.FACTORING]: ["date"],
  [ProductType.REAL_ESTATE_CF]: ["date"],
  [ProductType.DEPOSIT]: ["date"],
}

const AUTO_CONTRIBUTION_DATE_FIELDS = ["since", "until", "next_date"] as const

const getExportTemporalCapabilities = (
  feature: Feature | null,
  products: readonly ProductType[],
  selectedTemplate: Template | null,
): { hasDate: boolean; hasDatetime: boolean } => {
  if (!feature) {
    return { hasDate: true, hasDatetime: true }
  }
  const templateFieldSet = selectedTemplate?.fields?.length
    ? new Set(selectedTemplate.fields.map(item => item.field))
    : null
  const matchesField = (fields: readonly string[]) =>
    fields.some(field => !templateFieldSet || templateFieldSet.has(field))

  if (feature === "AUTO_CONTRIBUTIONS") {
    return {
      hasDate: matchesField(AUTO_CONTRIBUTION_DATE_FIELDS),
      hasDatetime: false,
    }
  }

  const activeProducts =
    products.length > 0 ? products : FEATURE_PRODUCT_MAP[feature]

  if (feature === "TRANSACTIONS") {
    return {
      hasDate: false,
      hasDatetime: activeProducts.some(product =>
        matchesField(TRANSACTION_DATETIME_FIELDS_BY_PRODUCT[product] ?? []),
      ),
    }
  }

  if (feature === "HISTORIC") {
    return {
      hasDate: activeProducts.some(product =>
        matchesField(HISTORIC_DATE_FIELDS_BY_PRODUCT[product] ?? []),
      ),
      hasDatetime: matchesField(HISTORIC_DATETIME_FIELDS),
    }
  }

  return {
    hasDate: activeProducts.some(product =>
      matchesField(POSITION_DATE_FIELDS_BY_PRODUCT[product] ?? []),
    ),
    hasDatetime: activeProducts.some(product =>
      matchesField(POSITION_DATETIME_FIELDS_BY_PRODUCT[product] ?? []),
    ),
  }
}

const QUICK_EXPORT_POSITION_PRIORITY: readonly ProductType[] = [
  ProductType.STOCK_ETF,
  ProductType.FUND,
  ProductType.ACCOUNT,
  ProductType.CRYPTO,
  ProductType.DEPOSIT,
  ProductType.REAL_ESTATE_CF,
  ProductType.FACTORING,
  ProductType.LOAN,
  ProductType.CARD,
]

interface QuickExportPreset {
  key: string
  label: string
  icon: ReactNode
  feature: Feature
  products: ProductType[]
}

const extractHeldProductTypes = (
  positionsData: EntitiesPosition | null,
): Set<ProductType> => {
  const held = new Set<ProductType>()
  if (!positionsData?.positions) {
    return held
  }
  Object.values(positionsData.positions).forEach(entityPositions => {
    if (!Array.isArray(entityPositions)) return
    entityPositions.forEach(globalPos => {
      const products = globalPos?.products
      if (!products || typeof products !== "object") return
      Object.entries(products).forEach(([productType, productData]) => {
        const entries = (productData as { entries?: any[] })?.entries
        if (!Array.isArray(entries) || entries.length === 0) return
        if (productType === ProductType.CRYPTO) {
          const hasAssets = entries.some(wallet =>
            Array.isArray(wallet?.assets) ? wallet.assets.length > 0 : true,
          )
          if (!hasAssets) return
        }
        held.add(productType as ProductType)
      })
    })
  })
  return held
}

const IMPORT_FIELD_LABEL_KEY_ALIASES: Record<string, string> = {
  ref: "reference",
  portfolio_name: "portfolio",
  avg_balance: "average_balance",
}

const hasImportedContent = (data: ImportedData | null): boolean => {
  if (!data) {
    return false
  }

  const positionList = Array.isArray(data.positions)
    ? data.positions
    : data.positions
      ? Object.values(data.positions as Record<string, any>)
      : []
  const hasPositions = positionList.some(position => {
    const products = position?.products ?? {}
    return Object.values(products).some(product => {
      const entries = (product as { entries?: any[] })?.entries
      return Array.isArray(entries) && entries.length > 0
    })
  })

  const accountTransactions = data.transactions?.account ?? []
  const investmentTransactions = data.transactions?.investment ?? []
  const hasTransactions = [accountTransactions, investmentTransactions].some(
    list => Array.isArray(list) && list.length > 0,
  )

  return hasPositions || hasTransactions
}

const buildProductOptions = (
  productTypes: readonly ProductType[],
  labels: Record<string, string>,
): MultiSelectOption[] =>
  productTypes.reduce<MultiSelectOption[]>((acc, productType) => {
    const label = labels[productType]
    if (label) {
      acc.push({ value: productType, label })
    }
    return acc
  }, [])

const sortTemplatesByName = (templates: Template[]) =>
  [...templates].sort((a, b) =>
    a.name.localeCompare(b.name, undefined, { sensitivity: "base" }),
  )

const formatDetectedDatePattern = (pattern: string) =>
  pattern === "ISO"
    ? "YYYY-MM-DD"
    : pattern
        .replace(/%d/g, "DD")
        .replace(/%m/g, "MM")
        .replace(/%Y/g, "YYYY")
        .replace(/%y/g, "YY")
        .replace(/%H/g, "HH")
        .replace(/%M/g, "mm")
        .replace(/%S/g, "ss")

const isTemplateForProduct = (template: Template, product: ProductType) =>
  !template.products?.length || template.products.includes(product)

const uniqueTemplateName = (fileName: string, templates: Template[]) => {
  const base = fileName.replace(/\.[^.]+$/, "").trim() || fileName
  const taken = new Set(templates.map(template => template.name.toLowerCase()))
  let name = base
  for (let suffix = 2; taken.has(name.toLowerCase()); suffix++) {
    name = `${base} ${suffix}`
  }
  return name
}

type FileImportAnalysisError =
  "unsupported" | "pdf_no_text" | "no_table" | "failed"

const CREATE_IMPORT_TEMPLATE_OPTION = "__create_import_template__"
const FILE_IMPORT_ACCEPT = [
  ".csv,.tsv,.xls,.xlsx,.html,.htm,.pdf,.txt,.png,.jpg,.jpeg,.webp,.gif",
].join(",")
const AI_ONLY_EXTENSIONS = [".txt"]

const isAiOnlyImportFile = (file: File) =>
  isImageFile(file) ||
  AI_ONLY_EXTENSIONS.some(extension =>
    file.name.toLowerCase().endsWith(extension),
  )

type TemplateSelectionPayload<TParams = Record<string, string> | null> = {
  id: string
  params: TParams
}

type FileExportFormErrors = Partial<
  Record<"feature" | "products" | "dateRange", string>
>

type FileImportFormErrors = Partial<
  Record<"feature" | "product" | "template" | "file" | "entity", string>
>

export default function ExportPage() {
  const { t, locale } = useI18n()
  const defaultNumberFormat = useMemo(
    () => (locale === "en-US" ? NumberFormat.ENGLISH : NumberFormat.EUROPEAN),
    [locale],
  )
  const {
    settings,
    showToast,
    fetchEntities,
    entities,
    fetchExternalIntegrations,
  } = useAppContext()
  const { positionsData, refreshData, invalidateTransactionsCache } =
    useFinancialData()
  const [activeTab, setActiveTab] = useState<"export" | "import">("export")
  const pageTabs: PageTab<"export" | "import">[] = [
    { key: "export", label: t.export.tabs.export, Icon: FileUp },
    { key: "import", label: t.export.tabs.import, Icon: Download },
  ]
  const [importErrors, setImportErrors] = useState<ImportError[] | null>(null)
  const [importErrorsContext, setImportErrorsContext] =
    useState<ImportErrorsContext | null>(null)
  const [importInfoWarnings, setImportInfoWarnings] = useState<
    ImportError[] | null
  >(null)
  const [showErrorDetails, setShowErrorDetails] = useState(false)
  const [templatesByType, setTemplatesByType] = useState<
    Record<TemplateType, Template[]>
  >({
    [TemplateType.EXPORT]: [],
    [TemplateType.IMPORT]: [],
  })
  const [templatesLoaded, setTemplatesLoaded] = useState<
    Record<TemplateType, boolean>
  >({
    [TemplateType.EXPORT]: false,
    [TemplateType.IMPORT]: false,
  })
  const [templatesLoading, setTemplatesLoading] = useState<
    Record<TemplateType, boolean>
  >({
    [TemplateType.EXPORT]: false,
    [TemplateType.IMPORT]: false,
  })
  const [isTemplateDialogOpen, setIsTemplateDialogOpen] = useState(false)
  const [templateDialogType, setTemplateDialogType] = useState(
    TemplateType.EXPORT,
  )
  const [templateFields, setTemplateFields] = useState<Partial<
    Record<Feature, TemplateFeatureDefinition[]>
  > | null>(null)
  const [isLoadingTemplateFields, setIsLoadingTemplateFields] = useState(false)
  const [isFileExportDialogOpen, setIsFileExportDialogOpen] = useState(false)
  const [fileExportFeature, setFileExportFeature] = useState<Feature | null>(
    null,
  )
  const [fileExportProducts, setFileExportProducts] = useState<ProductType[]>(
    [],
  )
  const [fileExportTemplateId, setFileExportTemplateId] = useState<
    string | null
  >(null)
  const [fileExportFromDate, setFileExportFromDate] = useState("")
  const [fileExportToDate, setFileExportToDate] = useState("")
  const [showMoreFileExportFeatures, setShowMoreFileExportFeatures] =
    useState(false)
  const [fileExportDateFormatPreset, setFileExportDateFormatPreset] =
    useState<FileExportDateFormatPreset>("ISO")
  const [fileExportDatetimeFormatPreset, setFileExportDatetimeFormatPreset] =
    useState<FileExportDatetimeFormatPreset>("ISO")
  const [fileExportDateFormat, setFileExportDateFormat] = useState("")
  const [fileExportDatetimeFormat, setFileExportDatetimeFormat] = useState("")
  const [fileExportErrors, setFileExportErrors] =
    useState<FileExportFormErrors>({})
  const [isFileExporting, setIsFileExporting] = useState(false)
  const [fileExportFormat, setFileExportFormat] = useState<FileFormat>(
    FileFormat.CSV,
  )
  const [fileExportNumberFormat, setFileExportNumberFormat] =
    useState<NumberFormat>(defaultNumberFormat)
  const [isFileImportDialogOpen, setIsFileImportDialogOpen] = useState(false)
  const [fileImportFeature, setFileImportFeature] = useState<Feature | null>(
    null,
  )
  const [fileImportProduct, setFileImportProduct] =
    useState<ProductType | null>(null)
  const [fileImportTemplate, setFileImportTemplate] =
    useState<TemplateSelectionPayload<Record<string, string>> | null>(null)
  const [fileImportNumberFormat, setFileImportNumberFormat] =
    useState<NumberFormat>(defaultNumberFormat)
  const [fileImportDateFormat, setFileImportDateFormat] = useState("")
  const [fileImportDatetimeFormat, setFileImportDatetimeFormat] = useState("")
  const [fileImportFile, setFileImportFile] = useState<File | null>(null)
  const [fileImportErrors, setFileImportErrors] =
    useState<FileImportFormErrors>({})
  const [isFileImporting, setIsFileImporting] = useState(false)
  const [fileImportEntityMode, setFileImportEntityMode] = useState<
    "select" | "new"
  >("select")
  const [fileImportSelectedEntity, setFileImportSelectedEntity] = useState("")
  const [fileImportCustomEntity, setFileImportCustomEntity] = useState("")
  const fileImportInputRef = useRef<HTMLInputElement | null>(null)
  const fileImportCardInputRef = useRef<HTMLInputElement | null>(null)
  const [isDraggingFile, setIsDraggingFile] = useState(false)
  const [isDraggingCardFile, setIsDraggingCardFile] = useState(false)
  const defaultCurrency = settings.general?.defaultCurrency || "EUR"
  const [fileImportAutoCurrency, setFileImportAutoCurrency] =
    useState<string>(defaultCurrency)
  const currencyOptions = useMemo(() => {
    if (typeof Intl?.supportedValuesOf === "function") {
      try {
        return Array.from(
          new Set(
            Intl.supportedValuesOf("currency").map(code => code.toUpperCase()),
          ),
        ).sort()
      } catch {
        // fallback below
      }
    }
    return ["EUR", "USD", "GBP", "CHF", "JPY"]
  }, [])
  const [fileImportAnalysis, setFileImportAnalysis] =
    useState<TemplateFieldsSuggestion | null>(null)
  const [isAnalyzingImportFile, setIsAnalyzingImportFile] = useState(false)
  const [fileImportAnalysisError, setFileImportAnalysisError] =
    useState<FileImportAnalysisError | null>(null)
  const fileImportAnalysisRequestRef = useRef(0)
  const [showFileImportFormatOptions, setShowFileImportFormatOptions] =
    useState(false)
  const [templateCreatePreset, setTemplateCreatePreset] =
    useState<TemplateCreatePreset | null>(null)
  const templateManagerFromImportRef = useRef(false)
  const [pendingImportTemplateName, setPendingImportTemplateName] = useState<
    string | null
  >(null)
  const [importPreviewData, setImportPreviewData] =
    useState<ImportedData | null>(null)
  const [showImportPreviewDialog, setShowImportPreviewDialog] = useState(false)
  const [fileImportUseAi, setFileImportUseAi] = useState(false)
  const [fileImportAiInstructions, setFileImportAiInstructions] = useState("")
  const [aiPreview, setAiPreview] = useState<{
    token: string
    request: FileImportRequest
    ai: AIImportMetadata | null
  } | null>(null)
  const fileImportJob = useFileImportJob()

  useEffect(() => {
    setFileExportNumberFormat(defaultNumberFormat)
    setFileImportNumberFormat(defaultNumberFormat)
  }, [defaultNumberFormat])

  useEffect(() => {
    fetchExternalIntegrations()
  }, [fetchExternalIntegrations])

  const renderFileExportFeatureSelector = () => {
    const showSecondaryOnNarrow =
      showMoreFileExportFeatures ||
      (fileExportFeature !== null &&
        SECONDARY_FILE_EXPORT_FEATURES.includes(fileExportFeature))

    return (
      <div className="space-y-2">
        <Label className="text-sm font-medium text-foreground">
          {t.export.file.featureLabel}
          <span className="ml-1 text-red-500">*</span>
        </Label>
        <div className="flex flex-wrap gap-2">
          {FILE_EXPORT_FEATURES.map(feature => {
            const isSecondary = SECONDARY_FILE_EXPORT_FEATURES.includes(feature)
            return (
              <button
                key={feature}
                type="button"
                onClick={() => {
                  if (fileExportFeature === feature) return
                  if (feature === "TRANSACTIONS") {
                    const defaultRange = getDefaultTransactionsExportRange()
                    setFileExportFromDate(defaultRange.from)
                    setFileExportToDate(defaultRange.to)
                  } else {
                    setFileExportFromDate("")
                    setFileExportToDate("")
                  }
                  clearFileExportError("dateRange")
                  setFileExportFeature(feature)
                  clearFileExportError("feature")
                }}
                className={cn(
                  "items-center gap-2 rounded-full border px-3 py-1.5 text-sm transition-colors",
                  isSecondary && !showSecondaryOnNarrow
                    ? "hidden sm:inline-flex"
                    : "inline-flex",
                  fileExportFeature === feature
                    ? "border-primary bg-primary text-primary-foreground"
                    : "border-border bg-muted/40 text-muted-foreground hover:bg-muted",
                )}
              >
                {featureIcons[feature]}
                <span>{featureLabels[feature]}</span>
              </button>
            )
          })}
          {!showSecondaryOnNarrow ? (
            <button
              type="button"
              aria-label={t.common.more}
              title={t.common.more}
              data-testid="file-export-more-features"
              onClick={() => setShowMoreFileExportFeatures(true)}
              className="inline-flex items-center justify-center rounded-full border border-dashed border-border bg-muted/40 px-2.5 py-1.5 text-sm text-muted-foreground transition-colors hover:bg-muted hover:text-foreground sm:hidden"
            >
              <Plus className="h-4 w-4" />
            </button>
          ) : null}
        </div>
        {fileExportErrors.feature ? (
          <p className="text-xs text-red-500">{fileExportErrors.feature}</p>
        ) : null}
      </div>
    )
  }

  const renderFileImportFeatureSelector = () => {
    return (
      <div className="space-y-2">
        <Label className="text-sm font-medium text-foreground">
          {t.export.fileImport.featureLabel}
          <span className="ml-1 text-red-500">*</span>
        </Label>
        <div className="flex flex-wrap gap-2">
          {FILE_IMPORT_FEATURES.map(feature => (
            <button
              key={feature}
              type="button"
              onClick={() => {
                if (fileImportFeature === feature) return
                setFileImportFeature(feature)
                setFileImportProduct(null)
                setFileImportTemplate(null)
                setFileImportEntityMode("select")
                setFileImportSelectedEntity("")
                setFileImportCustomEntity("")
                clearFileImportError("feature")
                clearFileImportError("template")
                clearFileImportError("product")
              }}
              className={cn(
                "inline-flex items-center gap-2 rounded-full border px-3 py-1.5 text-sm transition-colors",
                fileImportFeature === feature
                  ? "border-primary bg-primary text-primary-foreground"
                  : "border-border bg-muted/40 text-muted-foreground hover:bg-muted",
              )}
            >
              {featureIcons[feature]}
              <span>{featureLabels[feature]}</span>
            </button>
          ))}
        </div>
        {fileImportErrors.feature ? (
          <p className="text-xs text-red-500">{fileImportErrors.feature}</p>
        ) : null}
      </div>
    )
  }

  const renderProductPills = (
    options: MultiSelectOption[],
    isSelected: (product: ProductType) => boolean,
    onSelect: (product: ProductType) => void,
    hasError: boolean,
  ) => (
    <div className="flex flex-wrap gap-2">
      {options.map(option => {
        const product = option.value as ProductType
        const selected = isSelected(product)
        return (
          <button
            key={option.value}
            type="button"
            aria-pressed={selected}
            onClick={() => onSelect(product)}
            className={cn(
              "inline-flex items-center gap-2 rounded-full border px-3 py-1.5 text-sm transition-colors",
              selected
                ? "border-primary bg-primary text-primary-foreground"
                : hasError
                  ? "border-red-500/70 bg-muted/40 text-muted-foreground hover:bg-muted"
                  : "border-border bg-muted/40 text-muted-foreground hover:bg-muted",
            )}
          >
            {getIconForProductType(product, "h-3.5 w-3.5")}
            <span>{option.label}</span>
          </button>
        )
      })}
    </div>
  )

  const handleOpenFileExportDialog = (preset?: {
    feature: Feature
    products?: ProductType[]
  }) => {
    resetFileExportForm()
    if (preset) {
      setFileExportFeature(preset.feature)
      setFileExportProducts(preset.products ?? [])
      if (preset.feature === "TRANSACTIONS") {
        const defaultRange = getDefaultTransactionsExportRange()
        setFileExportFromDate(defaultRange.from)
        setFileExportToDate(defaultRange.to)
      }
    }
    setIsFileExportDialogOpen(true)
    if (!templatesLoaded[TemplateType.EXPORT]) {
      loadTemplates(TemplateType.EXPORT)
    }
  }

  const handleCloseFileExportDialog = () => {
    setIsFileExportDialogOpen(false)
    resetFileExportForm()
  }

  const validateFileExportForm = useCallback(() => {
    const errors: FileExportFormErrors = {}
    if (!fileExportFeature) {
      errors.feature = t.export.file.errors.featureRequired
    }
    const requiresProducts =
      fileExportFeature &&
      (FEATURE_PRODUCT_MAP[fileExportFeature]?.length ?? 0) > 0
    if (requiresProducts && fileExportProducts.length === 0) {
      errors.products = t.settings.errors.dataRequired.trim()
    }
    if (
      fileExportFeature === "TRANSACTIONS" &&
      fileExportFromDate &&
      fileExportToDate &&
      fileExportFromDate > fileExportToDate
    ) {
      errors.dateRange = t.export.file.errors.invalidDateRange
    }
    setFileExportErrors(errors)
    return Object.keys(errors).length === 0
  }, [
    fileExportFeature,
    fileExportProducts,
    fileExportFromDate,
    fileExportToDate,
    t,
  ])

  const handleFileExport = async () => {
    const isValid = validateFileExportForm()
    if (!isValid || !fileExportFeature) {
      return
    }

    const isTransactionsExport = fileExportFeature === "TRANSACTIONS"
    const selectedExportTemplate = fileExportTemplateId
      ? ((templatesByType[TemplateType.EXPORT] ?? []).find(
          template => template.id === fileExportTemplateId,
        ) ?? null)
      : null
    const temporalCapabilities = getExportTemporalCapabilities(
      fileExportFeature,
      fileExportProducts,
      selectedExportTemplate,
    )
    const payload: FileExportRequest = {
      format: fileExportFormat,
      number_format: fileExportNumberFormat,
      feature: fileExportFeature,
      data: fileExportProducts.length ? fileExportProducts : null,
      date_format: temporalCapabilities.hasDate
        ? fileExportDateFormat.trim() || null
        : null,
      datetime_format: temporalCapabilities.hasDatetime
        ? fileExportDatetimeFormat.trim() || null
        : null,
      from_date:
        isTransactionsExport && fileExportFromDate ? fileExportFromDate : null,
      to_date:
        isTransactionsExport && fileExportToDate ? fileExportToDate : null,
      template: fileExportTemplateId
        ? { id: fileExportTemplateId, params: null }
        : null,
    }

    setIsFileExporting(true)
    try {
      const result = await exportFile(payload)
      const filename = result.filename ?? "export"
      const blobUrl = URL.createObjectURL(result.blob)
      const anchor = document.createElement("a")
      anchor.href = blobUrl
      anchor.download = filename
      document.body.appendChild(anchor)
      anchor.click()
      document.body.removeChild(anchor)
      URL.revokeObjectURL(blobUrl)
      showToast(t.export.file.toast.success, "success")
      setIsFileExportDialogOpen(false)
      resetFileExportForm()
    } catch (error) {
      console.error("File export error:", error)
      let message = t.export.file.toast.error
      if (error instanceof ApiErrorException) {
        const code = error.code as keyof typeof t.errors
        const translated = (t.errors as Record<string, string>)[code]
        if (translated && !translated.includes("{entity}")) {
          message = translated
        }
      }
      showToast(message, "error")
    } finally {
      setIsFileExporting(false)
    }
  }

  const resetFileExportForm = useCallback(() => {
    setFileExportFeature(null)
    setFileExportProducts([])
    setFileExportTemplateId(null)
    setFileExportNumberFormat(defaultNumberFormat)
    setFileExportDateFormatPreset("ISO")
    setFileExportDatetimeFormatPreset("ISO")
    setFileExportDateFormat("")
    setFileExportDatetimeFormat("")
    setFileExportFromDate("")
    setFileExportToDate("")
    setShowMoreFileExportFeatures(false)
    setFileExportErrors({})
  }, [defaultNumberFormat])

  const clearFileExportError = useCallback(
    (field: keyof FileExportFormErrors) => {
      setFileExportErrors(prev => {
        if (!prev[field]) {
          return prev
        }
        const next = { ...prev }
        delete next[field]
        return next
      })
    },
    [],
  )

  const missingFromSuggestion = useMemo(
    () => fileImportAnalysis?.missing_required_fields ?? [],
    [fileImportAnalysis],
  )
  const unresolvableMissingFields = useMemo(
    () => missingFromSuggestion.filter(field => field !== "currency"),
    [missingFromSuggestion],
  )
  const needsAutoCurrencyFallback = useMemo(
    () => missingFromSuggestion.includes("currency"),
    [missingFromSuggestion],
  )
  const canAutoImportWithoutTemplate = Boolean(
    fileImportAnalysis &&
    !fileImportAnalysisError &&
    fileImportAnalysis.fields.length > 0 &&
    unresolvableMissingFields.length === 0,
  )

  const resetFileImportForm = useCallback(() => {
    setFileImportFeature(null)
    setFileImportProduct(null)
    setFileImportTemplate(null)
    setFileImportNumberFormat(defaultNumberFormat)
    setFileImportAutoCurrency(defaultCurrency)
    setFileImportDateFormat("")
    setFileImportDatetimeFormat("")
    setFileImportFile(null)
    setFileImportErrors({})
    setFileImportEntityMode("select")
    setFileImportSelectedEntity("")
    setFileImportCustomEntity("")
    setImportInfoWarnings(null)
    setImportPreviewData(null)
    setShowImportPreviewDialog(false)
    setShowFileImportFormatOptions(false)
    setPendingImportTemplateName(null)
    setFileImportUseAi(false)
    setFileImportAiInstructions("")
    setAiPreview(null)
    if (fileImportInputRef.current) {
      fileImportInputRef.current.value = ""
    }
  }, [defaultNumberFormat, defaultCurrency])

  const handleOpenFileImportDialog = (initialFile?: File | null) => {
    resetFileImportForm()
    if (initialFile) {
      setFileImportFile(initialFile)
      setFileImportUseAi(isAiOnlyImportFile(initialFile))
    }
    setIsFileImportDialogOpen(true)
    if (!templatesLoaded[TemplateType.IMPORT]) {
      loadTemplates(TemplateType.IMPORT)
    }
  }

  const handleCloseFileImportDialog = () => {
    setIsFileImportDialogOpen(false)
    resetFileImportForm()
  }

  const clearFileImportError = useCallback(
    (field: keyof FileImportFormErrors) => {
      setFileImportErrors(prev => {
        if (!prev[field]) {
          return prev
        }
        const next = { ...prev }
        delete next[field]
        return next
      })
    },
    [],
  )

  const validateFileImportForm = useCallback(() => {
    const errors: FileImportFormErrors = {}
    if (!fileImportFeature) {
      errors.feature = t.export.fileImport.errors.featureRequired
    }
    const requiresProduct =
      fileImportFeature &&
      (FEATURE_PRODUCT_MAP[fileImportFeature]?.length ?? 0) > 0
    if (requiresProduct && !fileImportProduct) {
      errors.product = t.export.fileImport.errors.productRequired
    }
    if (
      !fileImportUseAi &&
      !fileImportTemplate &&
      !canAutoImportWithoutTemplate
    ) {
      errors.template = t.export.templates.templateSelectRequired
    }
    if (!fileImportFile) {
      errors.file = t.export.fileImport.errors.fileRequired
    }
    const entityParam =
      fileImportEntityMode === "new"
        ? fileImportCustomEntity.trim()
        : fileImportSelectedEntity.trim()
    if (fileImportUseAi && !entityParam) {
      errors.entity = t.export.import.entityRequired
    }
    if (
      !entityParam &&
      !fileImportTemplate &&
      canAutoImportWithoutTemplate &&
      fileImportAnalysis &&
      !fileImportAnalysis.fields.some(f => f.field === "entity")
    ) {
      errors.entity = t.export.import.entityRequired
    }
    setFileImportErrors(errors)
    return Object.keys(errors).length === 0
  }, [
    fileImportFeature,
    fileImportProduct,
    fileImportTemplate,
    fileImportUseAi,
    canAutoImportWithoutTemplate,
    fileImportFile,
    fileImportEntityMode,
    fileImportCustomEntity,
    fileImportSelectedEntity,
    fileImportAnalysis,
    t,
  ])

  const handleFileImport = async (options?: { preview?: boolean }) => {
    const isPreviewRequest = options?.preview !== false
    const confirmingAiPreview = !isPreviewRequest && aiPreview !== null
    if (confirmingAiPreview) {
      await executeFileImport(
        {
          ...aiPreview.request,
          preview: false,
          previewToken: aiPreview.token,
        },
        null,
        false,
      )
      return
    }

    const isValid = validateFileImportForm()
    if (
      !isValid ||
      !fileImportFeature ||
      !fileImportProduct ||
      (!fileImportUseAi &&
        !fileImportTemplate &&
        !canAutoImportWithoutTemplate) ||
      !fileImportFile
    ) {
      return
    }

    const entityParam =
      fileImportEntityMode === "new"
        ? fileImportCustomEntity.trim()
        : fileImportSelectedEntity

    if (fileImportUseAi) {
      await executeFileImport(
        {
          feature: fileImportFeature,
          number_format: fileImportNumberFormat,
          product: fileImportProduct,
          templateParams: entityParam ? { entity: entityParam } : null,
          useAi: true,
          aiInstructions: fileImportAiInstructions.trim() || null,
        },
        fileImportFile,
        isPreviewRequest,
      )
      return
    }

    const templateParams = {
      ...(fileImportTemplate?.params ?? {}),
    }
    if (entityParam) {
      templateParams.entity = entityParam
    } else {
      delete templateParams.entity
    }

    const sanitizedTemplateParams =
      Object.keys(templateParams).length > 0 ? templateParams : null

    const dateFormatValue = fileImportDateFormat.trim()
    const datetimeFormatValue = fileImportDatetimeFormat.trim()

    let ephemeralFields: EphemeralTemplateFieldPayload[] | null = null
    if (!fileImportTemplate && fileImportAnalysis) {
      ephemeralFields = fileImportAnalysis.fields.map(field => ({
        field: field.field,
        name: field.name,
      }))
      if (needsAutoCurrencyFallback) {
        ephemeralFields.push({
          field: "currency",
          name: "currency",
          default: fileImportAutoCurrency || defaultCurrency,
        })
      }
    }

    const payload: FileImportRequest = {
      feature: fileImportFeature,
      number_format: fileImportNumberFormat,
      product: fileImportProduct,
      templateId: fileImportTemplate?.id ?? null,
      templateFields: ephemeralFields,
      templateParams: sanitizedTemplateParams,
    }

    if (dateFormatValue) {
      payload.date_format = dateFormatValue
    }
    if (datetimeFormatValue) {
      payload.datetime_format = datetimeFormatValue
    }
    if (!isPreviewRequest) {
      payload.preview = false
    }

    await executeFileImport(payload, fileImportFile, isPreviewRequest)
  }

  const executeFileImport = async (
    payload: FileImportRequest,
    file: File | null,
    isPreviewRequest: boolean,
  ) => {
    setIsFileImporting(true)
    try {
      const result = await fileImportJob.run(payload, file)
      if (result === null) {
        setIsFileImportDialogOpen(false)
        resetFileImportForm()
        return
      }
      const resultErrors = result.errors ?? []
      const infoWarnings = resultErrors.filter(
        error => error.type === ImportErrorType.UNEXPECTED_COLUMN,
      )
      const blockingErrors = resultErrors.filter(
        error => error.type !== ImportErrorType.UNEXPECTED_COLUMN,
      )

      setImportInfoWarnings(infoWarnings.length > 0 ? infoWarnings : null)

      if (blockingErrors.length > 0) {
        setImportErrors(resultErrors)
        setImportErrorsContext(isPreviewRequest ? "preview" : "import")
        setShowErrorDetails(true)
      } else {
        setImportErrors(null)
        setImportErrorsContext(null)
        setShowErrorDetails(false)
      }

      if (result.code !== "COMPLETED") {
        if (result.code === ImportResultCode.PREVIEW_EXPIRED) {
          setAiPreview(null)
          setShowImportPreviewDialog(false)
          setImportPreviewData(null)
        }
        const code = result.code as keyof typeof t.errors
        const translated = (t.errors as Record<string, string>)[code]
        const message =
          translated && !translated.includes("{entity}")
            ? translated
            : t.export.fileImport.toast.error
        showToast(message, "error")
        return
      }

      const importData = (result.data as ImportedData) ?? null

      if (isPreviewRequest) {
        setAiPreview(
          result.previewToken
            ? {
                token: result.previewToken,
                request: payload,
                ai: result.ai ?? null,
              }
            : null,
        )
        setImportPreviewData(importData)
        setShowImportPreviewDialog(true)
        return
      }

      if (hasImportedContent(importData)) {
        showToast(t.export.fileImport.toast.success, "success")
      } else {
        showToast(t.export.fileImport.toast.empty, "warning")
      }
      setIsFileImportDialogOpen(false)
      setShowImportPreviewDialog(false)
      setImportPreviewData(null)
      resetFileImportForm()
      invalidateTransactionsCache()
      await Promise.all([fetchEntities(), refreshData()])
    } catch (error) {
      console.error("File import error:", error)
      let message = t.export.fileImport.toast.error
      if (error instanceof ApiErrorException) {
        const code = error.code as keyof typeof t.errors
        const translated = (t.errors as Record<string, string>)[code]
        if (translated && !translated.includes("{entity}")) {
          message = translated
        }
      }
      showToast(message, "error")
    } finally {
      setIsFileImporting(false)
    }
  }

  const productTypeLabels = useMemo(() => {
    const enums = (t.enums as Record<string, any>) ?? {}
    return (enums.productType as Record<string, string>) ?? {}
  }, [t])

  const featureLabels = useMemo(() => {
    return {
      POSITION: t.features.POSITION,
      AUTO_CONTRIBUTIONS: t.features.AUTO_CONTRIBUTIONS,
      TRANSACTIONS: t.features.TRANSACTIONS,
      HISTORIC: t.features.HISTORIC,
    }
  }, [t])

  const previewStrings = useMemo(
    () => t.export.fileImport.preview as FileImportPreviewStrings,
    [t],
  )

  const previewWarningStrings = useMemo(
    () => ({
      title: t.importErrors.unexpectedColumn,
      description: t.importErrors.unexpectedColumnMessage,
    }),
    [t],
  )

  const templateFieldLabels = useMemo(
    () => (t.export?.templates?.fieldLabels ?? {}) as Record<string, string>,
    [t],
  )

  const positionOptions = useMemo<MultiSelectOption[]>(
    () => buildProductOptions(AVAILABLE_POSITION_OPTIONS, productTypeLabels),
    [productTypeLabels],
  )

  const transactionProductOptions = useMemo<MultiSelectOption[]>(
    () =>
      buildProductOptions(AVAILABLE_TRANSACTION_PRODUCTS, productTypeLabels),
    [productTypeLabels],
  )

  const historicProductOptions = useMemo<MultiSelectOption[]>(
    () => buildProductOptions(AVAILABLE_HISTORIC_PRODUCTS, productTypeLabels),
    [productTypeLabels],
  )

  const fileExportProductOptions = useMemo(() => {
    if (fileExportFeature === "POSITION") {
      return positionOptions
    }
    if (fileExportFeature === "TRANSACTIONS") {
      return transactionProductOptions
    }
    if (fileExportFeature === "HISTORIC") {
      return historicProductOptions
    }
    return []
  }, [
    fileExportFeature,
    positionOptions,
    transactionProductOptions,
    historicProductOptions,
  ])

  const quickExportPresets = useMemo<QuickExportPreset[]>(() => {
    const held = extractHeldProductTypes(positionsData)
    const presetTexts = t.export.file.quickPresets

    const positionPreset = (productType: ProductType): QuickExportPreset => ({
      key: `pos-${productType}`,
      label: productTypeLabels[productType] ?? productType,
      icon: getIconForAssetType(productType, "h-3.5 w-3.5"),
      feature: "POSITION",
      products: [productType],
    })

    if (held.size === 0) {
      return [
        positionPreset(ProductType.ACCOUNT),
        positionPreset(ProductType.STOCK_ETF),
        {
          key: "tx-account",
          label: presetTexts.accountMovements,
          icon: <ArrowLeftRight className="h-3.5 w-3.5 text-emerald-500" />,
          feature: "TRANSACTIONS",
          products: [ProductType.ACCOUNT],
        },
        {
          key: "tx-investments",
          label: presetTexts.fundAndStockOrders,
          icon: <TrendingUp className="h-3.5 w-3.5 text-blue-500" />,
          feature: "TRANSACTIONS",
          products: [ProductType.FUND, ProductType.STOCK_ETF],
        },
      ]
    }

    const heldPositionPresets = QUICK_EXPORT_POSITION_PRIORITY.filter(product =>
      held.has(product),
    )
      .slice(0, 4)
      .map(positionPreset)

    const txPresets: QuickExportPreset[] = []
    if (held.has(ProductType.ACCOUNT)) {
      txPresets.push({
        key: "tx-account",
        label: presetTexts.accountMovements,
        icon: <ArrowLeftRight className="h-3.5 w-3.5 text-emerald-500" />,
        feature: "TRANSACTIONS",
        products: [ProductType.ACCOUNT],
      })
    }
    if (held.has(ProductType.STOCK_ETF) && held.has(ProductType.FUND)) {
      txPresets.push({
        key: "tx-investments",
        label: presetTexts.fundAndStockOrders,
        icon: <TrendingUp className="h-3.5 w-3.5 text-blue-500" />,
        feature: "TRANSACTIONS",
        products: [ProductType.FUND, ProductType.STOCK_ETF],
      })
    } else if (held.has(ProductType.STOCK_ETF)) {
      txPresets.push({
        key: "tx-stocks",
        label: presetTexts.stockOrders,
        icon: <TrendingUp className="h-3.5 w-3.5 text-blue-500" />,
        feature: "TRANSACTIONS",
        products: [ProductType.STOCK_ETF],
      })
    } else if (held.has(ProductType.FUND)) {
      txPresets.push({
        key: "tx-funds",
        label: presetTexts.fundOrders,
        icon: <TrendingUp className="h-3.5 w-3.5 text-cyan-500" />,
        feature: "TRANSACTIONS",
        products: [ProductType.FUND],
      })
    }
    if (held.has(ProductType.CRYPTO) && txPresets.length < 2) {
      txPresets.push({
        key: "tx-crypto",
        label: presetTexts.cryptoMovements,
        icon: <ArrowLeftRight className="h-3.5 w-3.5 text-orange-500" />,
        feature: "TRANSACTIONS",
        products: [ProductType.CRYPTO],
      })
    }

    return [...heldPositionPresets, ...txPresets]
  }, [positionsData, productTypeLabels, t])

  const handleCloseErrorDetails = () => {
    setShowErrorDetails(false)
    setImportErrors(null)
    setImportErrorsContext(null)
  }

  const handleCloseImportPreviewDialog = () => {
    if (isFileImporting) {
      return
    }
    setShowImportPreviewDialog(false)
    setImportPreviewData(null)
    setAiPreview(null)
  }

  const handleConfirmImportPreview = () => {
    if (isFileImporting) {
      return
    }
    void handleFileImport({ preview: false })
  }

  const importPositionOptions = useMemo<MultiSelectOption[]>(
    () =>
      buildProductOptions(AVAILABLE_IMPORT_POSITION_OPTIONS, productTypeLabels),
    [productTypeLabels],
  )

  const importTransactionProductOptions = useMemo<MultiSelectOption[]>(
    () =>
      buildProductOptions(
        AVAILABLE_IMPORT_TRANSACTION_PRODUCTS,
        productTypeLabels,
      ),
    [productTypeLabels],
  )

  const fileImportProductOptions = useMemo(() => {
    if (fileImportFeature === "POSITION") {
      return importPositionOptions
    }
    if (fileImportFeature === "TRANSACTIONS") {
      return importTransactionProductOptions
    }
    return []
  }, [
    fileImportFeature,
    importPositionOptions,
    importTransactionProductOptions,
  ])

  const previewUnnamedEntry = t.export.fileImport.preview.unnamedEntry

  const updateTemplatesState = useCallback(
    (type: TemplateType, updater: (list: Template[]) => Template[]) => {
      setTemplatesByType(prev => {
        const current = prev[type] ?? []
        return {
          ...prev,
          [type]: sortTemplatesByName(updater(current)),
        }
      })
      setTemplatesLoaded(prev => ({ ...prev, [type]: true }))
    },
    [],
  )

  const loadTemplates = useCallback(
    async (type: TemplateType, options?: { force?: boolean }) => {
      if (templatesLoading[type]) {
        return
      }
      if (!options?.force && templatesLoaded[type]) {
        return
      }
      setTemplatesLoading(prev => ({ ...prev, [type]: true }))
      try {
        const data = await getTemplates(type)
        setTemplatesByType(prev => ({
          ...prev,
          [type]: sortTemplatesByName(data),
        }))
        setTemplatesLoaded(prev => ({ ...prev, [type]: true }))
      } catch (error) {
        console.error("Failed to load templates", error)
        showToast(t.export.templates.toast.loadError, "error")
      } finally {
        setTemplatesLoading(prev => ({ ...prev, [type]: false }))
      }
    },
    [
      templatesLoading,
      templatesLoaded,
      showToast,
      t.export.templates.toast.loadError,
    ],
  )

  const fetchTemplateFields = useCallback(
    async (force = false) => {
      if (templateFields && !force) {
        return
      }
      if (isLoadingTemplateFields) {
        return
      }
      setIsLoadingTemplateFields(true)
      try {
        const fields = await getTemplateFields()
        setTemplateFields(
          fields as Partial<Record<Feature, TemplateFeatureDefinition[]>>,
        )
      } catch (error) {
        console.error("Failed to load template fields", error)
        showToast(t.export.templates.toast.fieldsError, "error")
      } finally {
        setIsLoadingTemplateFields(false)
      }
    },
    [
      templateFields,
      isLoadingTemplateFields,
      showToast,
      t.export.templates.toast.fieldsError,
    ],
  )

  const handleCreateTemplate = useCallback(
    async (payload: TemplateCreatePayload) => {
      try {
        const created = await createTemplate(payload)
        if (created) {
          updateTemplatesState(payload.type, list => [...list, created])
        } else {
          await loadTemplates(payload.type, { force: true })
        }
        showToast(t.export.templates.toast.createSuccess, "success")
        if (
          templateManagerFromImportRef.current &&
          payload.type === TemplateType.IMPORT
        ) {
          templateManagerFromImportRef.current = false
          setTemplateCreatePreset(null)
          setIsTemplateDialogOpen(false)
          setPendingImportTemplateName(payload.name)
        }
      } catch (error) {
        console.error("Failed to create template", error)
        showToast(t.export.templates.toast.saveError, "error")
        throw error
      }
    },
    [
      updateTemplatesState,
      loadTemplates,
      showToast,
      t.export.templates.toast.createSuccess,
      t.export.templates.toast.saveError,
    ],
  )

  const handleUpdateTemplate = useCallback(
    async (payload: TemplateUpdatePayload) => {
      try {
        const updated = await updateTemplateRequest(payload)
        if (updated) {
          updateTemplatesState(payload.type, list =>
            list.map(template =>
              template.id === updated.id ? updated : template,
            ),
          )
        } else {
          await loadTemplates(payload.type, { force: true })
        }
        showToast(t.export.templates.toast.updateSuccess, "success")
      } catch (error) {
        console.error("Failed to update template", error)
        showToast(t.export.templates.toast.saveError, "error")
        throw error
      }
    },
    [
      updateTemplatesState,
      loadTemplates,
      showToast,
      t.export.templates.toast.updateSuccess,
      t.export.templates.toast.saveError,
    ],
  )

  const handleDeleteTemplate = useCallback(
    async (id: string) => {
      try {
        await deleteTemplateRequest(id)
        updateTemplatesState(templateDialogType, list =>
          list.filter(template => template.id !== id),
        )
        showToast(t.export.templates.toast.deleteSuccess, "success")
      } catch (error) {
        console.error("Failed to delete template", error)
        showToast(t.export.templates.toast.deleteError, "error")
        throw error
      }
    },
    [
      templateDialogType,
      updateTemplatesState,
      showToast,
      t.export.templates.toast.deleteSuccess,
      t.export.templates.toast.deleteError,
    ],
  )

  const handleOpenTemplatesDialog = (type: TemplateType) => {
    templateManagerFromImportRef.current = false
    setTemplateCreatePreset(null)
    setTemplateDialogType(type)
    setIsTemplateDialogOpen(true)
    if (!templatesLoaded[type]) {
      loadTemplates(type)
    }
    fetchTemplateFields()
  }

  const handleCloseTemplatesDialog = () => {
    templateManagerFromImportRef.current = false
    setTemplateCreatePreset(null)
    setIsTemplateDialogOpen(false)
  }

  const openImportTemplateManager = (preset: TemplateCreatePreset | null) => {
    handleOpenTemplatesDialog(TemplateType.IMPORT)
    templateManagerFromImportRef.current = true
    setTemplateCreatePreset(preset)
  }

  const handleCreateTemplateFromFile = () => {
    if (
      !fileImportAnalysis ||
      !fileImportFeature ||
      !fileImportProduct ||
      !fileImportFile
    ) {
      openImportTemplateManager(null)
      return
    }
    openImportTemplateManager({
      name: uniqueTemplateName(
        fileImportFile.name,
        templatesByType[TemplateType.IMPORT] ?? [],
      ),
      feature: fileImportFeature,
      product: fileImportProduct,
      fileName: fileImportFile.name,
      suggestion: fileImportAnalysis,
    })
  }

  const selectFileImportTemplate = useCallback(
    (templateId: string | null) => {
      setFileImportTemplate(
        templateId
          ? { id: templateId, params: {} as Record<string, string> }
          : null,
      )
      clearFileImportError("template")
    },
    [clearFileImportError],
  )

  const selectFileImportProduct = (product: ProductType) => {
    if (fileImportProduct === product) return
    setFileImportProduct(product)
    clearFileImportError("product")
    setFileImportEntityMode("select")
    setFileImportSelectedEntity("")
    setFileImportCustomEntity("")
    clearFileImportError("entity")
    const currentTemplate = fileImportTemplate
      ? (templatesByType[TemplateType.IMPORT] ?? []).find(
          template => template.id === fileImportTemplate.id,
        )
      : null
    if (
      fileImportTemplate &&
      !(currentTemplate && isTemplateForProduct(currentTemplate, product))
    ) {
      selectFileImportTemplate(null)
    }
  }

  const importTemplates = templatesByType[TemplateType.IMPORT]

  useEffect(() => {
    if (fileImportProductOptions.length === 1 && !fileImportProduct) {
      setFileImportProduct(fileImportProductOptions[0].value as ProductType)
    }
  }, [fileImportProductOptions, fileImportProduct])

  useEffect(() => {
    const requestId = ++fileImportAnalysisRequestRef.current
    setFileImportAnalysis(null)
    setFileImportAnalysisError(null)
    if (
      !isFileImportDialogOpen ||
      !fileImportFeature ||
      !fileImportProduct ||
      !fileImportFile ||
      fileImportUseAi
    ) {
      setIsAnalyzingImportFile(false)
      return
    }
    setIsAnalyzingImportFile(true)
    suggestTemplateFields(fileImportFile, fileImportFeature, fileImportProduct)
      .then(suggestion => {
        if (requestId !== fileImportAnalysisRequestRef.current) return
        setFileImportAnalysis(suggestion)
        if (suggestion.number_format) {
          setFileImportNumberFormat(suggestion.number_format)
        }
        setFileImportAutoCurrency(
          suggestion.detected_currency || defaultCurrency,
        )
        const bestMatch = suggestion.matching_templates?.[0]
        if (bestMatch) {
          setFileImportTemplate(
            prev =>
              prev ?? { id: bestMatch, params: {} as Record<string, string> },
          )
          clearFileImportError("template")
        } else {
          const missingNonCurrency = (
            suggestion.missing_required_fields ?? []
          ).filter(field => field !== "currency")
          if (suggestion.fields.length > 0 && missingNonCurrency.length === 0) {
            clearFileImportError("template")
          }
        }
      })
      .catch(error => {
        if (requestId !== fileImportAnalysisRequestRef.current) return
        const code =
          typeof error === "object" && error && "code" in error
            ? (error as { code?: unknown }).code
            : undefined
        setFileImportAnalysisError(
          code === "PDF_NO_TEXT_LAYER"
            ? "pdf_no_text"
            : code === "NO_TABLE_FOUND"
              ? "no_table"
              : code === "UNSUPPORTED_FILE_FORMAT"
                ? "unsupported"
                : "failed",
        )
      })
      .finally(() => {
        if (requestId === fileImportAnalysisRequestRef.current) {
          setIsAnalyzingImportFile(false)
        }
      })
  }, [
    isFileImportDialogOpen,
    fileImportFeature,
    fileImportProduct,
    fileImportFile,
    fileImportUseAi,
    importTemplates,
    defaultCurrency,
    clearFileImportError,
  ])

  const { job: currentImportJob, discard: discardImportJob } = fileImportJob
  useEffect(() => {
    const { status, reviewRequested, result, request } = currentImportJob
    if (status !== "ready" || !reviewRequested || !result || !request) return
    discardImportJob()
    setAiPreview(
      result.previewToken
        ? { token: result.previewToken, request, ai: result.ai ?? null }
        : null,
    )
    const resultErrors = result.errors ?? []
    const infoWarnings = resultErrors.filter(
      error => error.type === ImportErrorType.UNEXPECTED_COLUMN,
    )
    setImportInfoWarnings(infoWarnings.length > 0 ? infoWarnings : null)
    if (resultErrors.length > infoWarnings.length) {
      setImportErrors(resultErrors)
      setImportErrorsContext("preview")
      setShowErrorDetails(true)
    }
    setImportPreviewData((result.data as ImportedData) ?? null)
    setShowImportPreviewDialog(true)
  }, [currentImportJob, discardImportJob])

  useEffect(() => {
    if (!pendingImportTemplateName) return
    const created = (importTemplates ?? []).find(
      template => template.id && template.name === pendingImportTemplateName,
    )
    if (!created?.id) return
    setPendingImportTemplateName(null)
    if (
      created.feature === fileImportFeature &&
      (!fileImportProduct || isTemplateForProduct(created, fileImportProduct))
    ) {
      selectFileImportTemplate(created.id)
    }
  }, [
    pendingImportTemplateName,
    importTemplates,
    fileImportFeature,
    fileImportProduct,
    selectFileImportTemplate,
  ])

  const initialTemplateFetchRef = useRef<Record<TemplateType, boolean>>({
    [TemplateType.EXPORT]: false,
    [TemplateType.IMPORT]: false,
  })

  useEffect(() => {
    if (initialTemplateFetchRef.current[TemplateType.EXPORT]) {
      return
    }
    initialTemplateFetchRef.current[TemplateType.EXPORT] = true
    loadTemplates(TemplateType.EXPORT)
  }, [loadTemplates])

  useEffect(() => {
    if (activeTab !== "import") {
      return
    }
    if (initialTemplateFetchRef.current[TemplateType.IMPORT]) {
      return
    }
    initialTemplateFetchRef.current[TemplateType.IMPORT] = true
    loadTemplates(TemplateType.IMPORT)
  }, [activeTab, loadTemplates])

  useEffect(() => {
    if (!fileExportFeature) {
      setFileExportProducts([])
      return
    }
    const allowedProducts = FEATURE_PRODUCT_MAP[fileExportFeature] ?? []
    if (allowedProducts.length === 0) {
      setFileExportProducts([])
      return
    }
    setFileExportProducts(prev => {
      const filtered = prev.filter(product => allowedProducts.includes(product))
      if (filtered.length === prev.length) {
        return prev
      }
      return filtered
    })
  }, [fileExportFeature])

  useEffect(() => {
    if (!fileExportFeature || !fileExportTemplateId) {
      return
    }
    const templates = templatesByType[TemplateType.EXPORT] ?? []
    const matchesFeature = templates.some(
      template =>
        template.id === fileExportTemplateId &&
        template.feature === fileExportFeature,
    )
    if (!matchesFeature) {
      setFileExportTemplateId(null)
    }
  }, [fileExportFeature, fileExportTemplateId, templatesByType])

  const renderTemplatesCard = (type: TemplateType) => {
    const templateTexts = t.export.templates
    const templates = templatesByType[type] ?? []
    const isLoading = templatesLoading[type]
    const cardTitle = templateTexts.cardTitle[type]
    const countLabel =
      templates.length === 0
        ? templateTexts.cardNotConfigured
        : templateTexts.cardCountLabel.replace(
            "{count}",
            String(templates.length),
          )

    return (
      <Card
        key={`templates-${type}`}
        className={EDGE_CARD}
        data-testid={`templates-card-${type}`}
      >
        <CardContent className="flex items-center gap-3 px-4 py-3 sm:px-6">
          <LayoutTemplate className="h-5 w-5 shrink-0 text-primary" />
          <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-3 gap-y-1">
            <CardTitle className="text-base">{cardTitle}</CardTitle>
            <Badge variant="outline" className="text-center">
              {isLoading ? (
                <span className="flex items-center gap-1 text-xs">
                  <LoadingSpinner className="h-4 w-4" />
                  {t.common.loading}
                </span>
              ) : (
                countLabel
              )}
            </Badge>
          </div>
          <Button
            variant="outline"
            size="sm"
            className="shrink-0"
            onClick={() => handleOpenTemplatesDialog(type)}
          >
            <LayoutTemplate className="mr-2 h-4 w-4" />
            {templateTexts.manageButton}
          </Button>
        </CardContent>
      </Card>
    )
  }

  const renderFileExportCard = () => (
    <Card className={EDGE_CARD}>
      <CardHeader className="space-y-3 pb-4">
        <div className="flex items-center justify-between">
          <div className="flex items-center">
            <FileText className="mr-2 h-5 w-5 text-primary" />
            <CardTitle>{t.export.file.cardTitle}</CardTitle>
          </div>
          <Badge variant="secondary" className="text-center">
            {t.export.file.singleRunBadge}
          </Badge>
        </div>
        <p className="text-sm text-muted-foreground">
          {t.export.file.cardDescription}
        </p>
      </CardHeader>
      <CardContent className="space-y-4">
        <div className="-mx-6 border-y border-border/60 bg-muted/20 px-6 py-3.5">
          <div className="mb-2.5 text-xs font-medium text-muted-foreground">
            {t.export.file.quickPickLabel}
          </div>
          <div className="flex flex-wrap gap-2">
            {quickExportPresets.map(preset => (
              <button
                key={preset.key}
                type="button"
                onClick={() =>
                  handleOpenFileExportDialog({
                    feature: preset.feature,
                    products: preset.products,
                  })
                }
                className="inline-flex items-center gap-1.5 rounded-full border border-border/80 bg-background/80 px-3 py-1 text-xs font-medium text-foreground shadow-xs transition-colors hover:border-primary/50 hover:bg-muted"
              >
                {preset.icon}
                <span>{preset.label}</span>
              </button>
            ))}
          </div>
        </div>
        <div className="flex justify-end">
          <Button
            onClick={() => handleOpenFileExportDialog()}
            className="w-full sm:w-auto"
          >
            <Download className="mr-2 h-4 w-4" />
            {t.export.file.exportButton}
          </Button>
        </div>
      </CardContent>
    </Card>
  )

  const renderFileImportCard = () => (
    <Card className={EDGE_CARD}>
      <CardHeader className="space-y-3 pb-4">
        <div className="flex items-center justify-between">
          <div className="flex items-center">
            <FileUp className="mr-2 h-5 w-5 text-primary" />
            <CardTitle>{t.export.fileImport.cardTitle}</CardTitle>
          </div>
          <Badge variant="secondary" className="text-center">
            {t.export.fileImport.singleRunBadge}
          </Badge>
        </div>
        <p className="text-sm text-muted-foreground">
          {t.export.fileImport.cardDescription}
        </p>
      </CardHeader>
      <CardContent className="space-y-4">
        <input
          ref={fileImportCardInputRef}
          id="file-import-card-input"
          type="file"
          accept={FILE_IMPORT_ACCEPT}
          className="hidden"
          onChange={event => {
            const nextFile = event.target.files?.[0] ?? null
            event.target.value = ""
            if (nextFile) {
              handleOpenFileImportDialog(nextFile)
            }
          }}
        />
        <div
          role="button"
          tabIndex={0}
          onClick={() => fileImportCardInputRef.current?.click()}
          onKeyDown={event => {
            if (event.key === "Enter" || event.key === " ") {
              event.preventDefault()
              fileImportCardInputRef.current?.click()
            }
          }}
          onDragEnter={event => {
            event.preventDefault()
            event.stopPropagation()
            setIsDraggingCardFile(true)
          }}
          onDragOver={event => {
            event.preventDefault()
            event.stopPropagation()
            setIsDraggingCardFile(true)
          }}
          onDragLeave={event => {
            event.preventDefault()
            event.stopPropagation()
            const next = event.relatedTarget as Node | null
            if (next && event.currentTarget.contains(next)) return
            setIsDraggingCardFile(false)
          }}
          onDrop={event => {
            event.preventDefault()
            event.stopPropagation()
            setIsDraggingCardFile(false)
            const droppedFile = event.dataTransfer.files?.[0] ?? null
            if (droppedFile) {
              handleOpenFileImportDialog(droppedFile)
            }
          }}
          className={cn(
            "group -mx-6 flex cursor-pointer items-center gap-3 border-y border-dashed px-6 py-3.5 text-left transition-colors focus-visible:outline-hidden focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
            isDraggingCardFile
              ? "border-primary bg-primary/5"
              : "border-border/70 bg-muted/20 hover:border-primary/50 hover:bg-muted/40",
          )}
        >
          <div
            className={cn(
              "flex h-9 w-9 shrink-0 items-center justify-center rounded-md border transition-colors",
              isDraggingCardFile
                ? "border-primary/40 bg-primary/10 text-primary"
                : "border-border/60 bg-background text-muted-foreground group-hover:text-foreground",
            )}
          >
            <FileUp className="h-4 w-4" />
          </div>
          <div className="min-w-0 flex-1">
            <p className="text-sm font-medium text-foreground">
              {isDraggingCardFile
                ? t.export.fileImport.cardDropActive
                : t.export.fileImport.cardDropTitle}
            </p>
            <p className="text-xs text-muted-foreground">
              {t.export.fileImport.cardDropSubtitle}
            </p>
          </div>
        </div>
        <div className="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-end">
          {fileImportJob.job.status === "running" &&
          fileImportJob.job.background ? (
            <span
              data-testid="file-import-running"
              className="flex items-center gap-2 text-xs text-muted-foreground"
            >
              <LoadingSpinner className="h-3.5 w-3.5" />
              {t.export.fileImport.background.running}
            </span>
          ) : null}
          {fileImportJob.job.status === "ready" ? (
            <Button
              variant="outline"
              className="w-full sm:w-auto"
              onClick={fileImportJob.requestReview}
            >
              <Sparkles className="mr-2 h-4 w-4" />
              {t.export.fileImport.background.review}
            </Button>
          ) : null}
          {fileImportJob.job.status === "running" &&
          fileImportJob.job.background ? null : (
            <Button
              onClick={() => handleOpenFileImportDialog()}
              disabled={fileImportJob.job.status === "running"}
              className="w-full sm:w-auto"
            >
              <FileUp className="mr-2 h-4 w-4" />
              {t.export.fileImport.importButton}
            </Button>
          )}
        </div>
      </CardContent>
    </Card>
  )

  const renderImportPreviewDialog = () => (
    <FileImportPreviewDialog
      isOpen={showImportPreviewDialog}
      isLoading={isFileImporting}
      locale={locale}
      previewStrings={previewStrings}
      loadingLabel={t.common.loading}
      productTypeLabels={productTypeLabels}
      importData={importPreviewData}
      templateFieldLabels={templateFieldLabels ?? {}}
      previewUnnamedEntry={previewUnnamedEntry}
      warningStrings={previewWarningStrings}
      infoWarnings={importInfoWarnings}
      aiNotice={
        aiPreview?.ai
          ? t.export.fileImport.ai.extractedBy.replace(
              "{model}",
              aiPreview.ai.model,
            )
          : null
      }
      onClose={handleCloseImportPreviewDialog}
      onConfirm={handleConfirmImportPreview}
    />
  )

  const renderFileExportDialog = () => {
    const requiresProducts =
      fileExportFeature &&
      (FEATURE_PRODUCT_MAP[fileExportFeature]?.length ?? 0) > 0
    const exportTemplates = templatesByType[TemplateType.EXPORT] ?? []
    const filteredTemplates = exportTemplates.filter(template => {
      if (!template.id) {
        return false
      }
      if (!fileExportFeature) {
        return true
      }
      return template.feature === fileExportFeature
    })
    const templateOptions = [
      ...filteredTemplates.map(template => ({
        value: String(template.id),
        label: template.name,
      })),
      {
        value: CREATE_IMPORT_TEMPLATE_OPTION,
        label: t.export.templates.templateCreateOption,
        icon: PlusCircle,
      },
    ]
    const hasTemplateOptions = filteredTemplates.length > 0
    const selectedTemplateValues = fileExportTemplateId
      ? [fileExportTemplateId]
      : []
    const selectedExportTemplate = fileExportTemplateId
      ? (exportTemplates.find(
          template => template.id === fileExportTemplateId,
        ) ?? null)
      : null
    const exportTemporalCapabilities = getExportTemporalCapabilities(
      fileExportFeature,
      fileExportProducts,
      selectedExportTemplate,
    )

    const today = new Date()
    const todayIso = format(today, "yyyy-MM-dd")
    const currentYear = today.getFullYear()
    const lastYear = currentYear - 1
    const dateRangeTexts = t.export.file.dateRange
    const dateRangePresets = [
      {
        key: "allTime",
        label: dateRangeTexts.presets.allTime,
        from: "",
        to: "",
      },
      {
        key: "last30Days",
        label: dateRangeTexts.presets.last30Days,
        from: format(subDays(today, 30), "yyyy-MM-dd"),
        to: todayIso,
      },
      {
        key: "last3Months",
        label: dateRangeTexts.presets.last3Months,
        from: format(subMonths(today, 3), "yyyy-MM-dd"),
        to: todayIso,
      },
      {
        key: "last6Months",
        label: dateRangeTexts.presets.last6Months,
        from: format(subMonths(today, 6), "yyyy-MM-dd"),
        to: todayIso,
      },
      {
        key: "thisYear",
        label: dateRangeTexts.presets.thisYear,
        from: `${currentYear}-01-01`,
        to: todayIso,
      },
      {
        key: "lastYear",
        label: dateRangeTexts.presets.lastYear,
        from: `${lastYear}-01-01`,
        to: `${lastYear}-12-31`,
      },
    ]

    return (
      <AnimatePresence>
        {isFileExportDialogOpen && (
          <motion.div
            className="fixed inset-0 z-10000 flex items-center justify-center bg-black/60 p-2 sm:p-3 lg:p-6"
            initial={{ opacity: 0 }}
            animate={{ opacity: 1 }}
            exit={{ opacity: 0 }}
            transition={{ duration: 0.2, ease: "easeOut" }}
          >
            <motion.div
              initial={{ opacity: 0, scale: 0.95, y: 10 }}
              animate={{ opacity: 1, scale: 1, y: 0 }}
              exit={{ opacity: 0, scale: 0.95, y: 10 }}
              transition={{ duration: 0.2, ease: "easeOut" }}
              className="w-full max-w-3xl min-w-0"
            >
              <Card className="flex max-h-[90vh] w-full min-w-0 flex-col overflow-hidden">
                <CardContent className="min-w-0 flex-1 space-y-4 overflow-y-auto px-3 py-3 sm:space-y-6 sm:px-6 sm:py-5">
                  <div className="space-y-1">
                    <h2 className="text-lg font-semibold">
                      {t.export.file.dialogTitle}
                    </h2>
                    <p className="text-sm text-muted-foreground">
                      {t.export.file.dialogDescription}
                    </p>
                  </div>

                  <div className="space-y-4">
                    {renderFileExportFeatureSelector()}

                    {requiresProducts ? (
                      <div className="space-y-1.5 sm:space-y-2">
                        <div className="flex flex-wrap items-center justify-between gap-x-2 gap-y-0.5">
                          <Label className="mb-0">
                            {t.export.file.productsLabel}
                            <span className="ml-1 text-red-500">*</span>
                          </Label>
                          <span className="text-xs text-muted-foreground">
                            {t.export.file.productsHint}
                          </span>
                        </div>
                        {renderProductPills(
                          fileExportProductOptions,
                          product => fileExportProducts.includes(product),
                          product => {
                            setFileExportProducts(prev =>
                              prev.includes(product)
                                ? prev.filter(item => item !== product)
                                : [...prev, product],
                            )
                            clearFileExportError("products")
                          },
                          Boolean(fileExportErrors.products),
                        )}
                        {fileExportErrors.products ? (
                          <p className="text-xs text-red-500">
                            {fileExportErrors.products}
                          </p>
                        ) : null}
                      </div>
                    ) : fileExportFeature ? (
                      <p className="text-xs text-muted-foreground">
                        {t.export.file.productsInfo}
                      </p>
                    ) : null}

                    {fileExportFeature === "TRANSACTIONS" ? (
                      <div className="space-y-2">
                        <Label>{dateRangeTexts.label}</Label>
                        <div className="flex flex-wrap gap-1.5">
                          {dateRangePresets.map(preset => {
                            const isSelected =
                              fileExportFromDate === preset.from &&
                              fileExportToDate === preset.to
                            return (
                              <button
                                key={preset.key}
                                type="button"
                                aria-pressed={isSelected}
                                onClick={() => {
                                  setFileExportFromDate(preset.from)
                                  setFileExportToDate(preset.to)
                                  clearFileExportError("dateRange")
                                }}
                                className={cn(
                                  "rounded-full border px-2.5 py-1 text-xs font-medium transition-colors",
                                  isSelected
                                    ? "border-primary bg-primary text-primary-foreground"
                                    : "border-border bg-muted/40 text-muted-foreground hover:bg-muted hover:text-foreground",
                                )}
                              >
                                {preset.label}
                              </button>
                            )
                          })}
                        </div>
                        <div className="grid gap-2.5 sm:grid-cols-2">
                          <DatePicker
                            id="file-export-from-date"
                            value={fileExportFromDate}
                            onChange={value => {
                              setFileExportFromDate(value)
                              clearFileExportError("dateRange")
                            }}
                            placeholder={dateRangeTexts.fromPlaceholder}
                            className={cn(
                              fileExportErrors.dateRange
                                ? "border-red-500"
                                : undefined,
                            )}
                          />
                          <DatePicker
                            id="file-export-to-date"
                            value={fileExportToDate}
                            onChange={value => {
                              setFileExportToDate(value)
                              clearFileExportError("dateRange")
                            }}
                            placeholder={dateRangeTexts.toPlaceholder}
                            className={cn(
                              fileExportErrors.dateRange
                                ? "border-red-500"
                                : undefined,
                            )}
                          />
                        </div>
                        {fileExportErrors.dateRange ? (
                          <p className="text-xs text-red-500">
                            {fileExportErrors.dateRange}
                          </p>
                        ) : null}
                      </div>
                    ) : null}

                    <div className="space-y-1.5 sm:space-y-2">
                      <div className="flex items-center gap-2">
                        <Label className="mb-0" htmlFor="file-export-template">
                          {t.export.file.templateLabel}
                        </Label>
                        <Popover>
                          <PopoverTrigger asChild>
                            <button
                              className="inline-flex rounded text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-hidden focus-visible:ring-2 focus-visible:ring-ring"
                              aria-label={t.export.templates.templateSelectInfo}
                            >
                              <Info className="h-3.5 w-3.5" />
                            </button>
                          </PopoverTrigger>
                          <PopoverContent side="right" className="w-64">
                            <p className="text-sm">
                              {t.export.templates.templateSelectInfo}
                            </p>
                          </PopoverContent>
                        </Popover>
                      </div>
                      <MultiSelect
                        options={templateOptions}
                        value={selectedTemplateValues}
                        onChange={value => {
                          const nextValue = value[value.length - 1] ?? null
                          if (nextValue === CREATE_IMPORT_TEMPLATE_OPTION) {
                            handleOpenTemplatesDialog(TemplateType.EXPORT)
                            return
                          }
                          setFileExportTemplateId(nextValue ?? null)
                        }}
                        placeholder={t.export.file.templatePlaceholder}
                        disabled={!fileExportFeature}
                        closeOnSelect
                      />
                      {!fileExportFeature ? (
                        <p className="text-xs text-muted-foreground">
                          {t.export.file.templateFeatureHint}
                        </p>
                      ) : !hasTemplateOptions ? (
                        <p className="text-xs text-muted-foreground">
                          {t.export.templates.templateSelectNoOptions}
                        </p>
                      ) : (
                        <p className="text-xs text-muted-foreground">
                          {t.export.file.templateInfo}
                        </p>
                      )}
                    </div>

                    <div className="grid gap-4 sm:grid-cols-2">
                      <div className="space-y-2">
                        <Label>{t.export.file.formatLabel}</Label>
                        <div className="flex flex-wrap gap-2">
                          {FILE_EXPORT_FORMATS.map(formatOption => {
                            const isSelected = fileExportFormat === formatOption
                            return (
                              <button
                                key={formatOption}
                                type="button"
                                aria-pressed={isSelected}
                                onClick={() =>
                                  setFileExportFormat(formatOption)
                                }
                                className={cn(
                                  "inline-flex items-center gap-2 rounded-full border px-3 py-1.5 text-sm transition-colors",
                                  isSelected
                                    ? "border-primary bg-primary text-primary-foreground"
                                    : "border-border bg-muted/40 text-muted-foreground hover:bg-muted hover:text-foreground",
                                )}
                              >
                                {t.export.file.formats[formatOption]}
                              </button>
                            )
                          })}
                        </div>
                      </div>

                      <div className="space-y-2">
                        <div className="flex items-center gap-2">
                          <Label className="mb-0">
                            {t.export.file.numberFormatLabel}
                          </Label>
                          <Popover>
                            <PopoverTrigger asChild>
                              <button
                                type="button"
                                className="inline-flex rounded text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-hidden focus-visible:ring-2 focus-visible:ring-ring"
                                aria-label={t.export.file.numberFormatHint}
                              >
                                <Info className="h-3.5 w-3.5" />
                              </button>
                            </PopoverTrigger>
                            <PopoverContent side="right" className="w-64">
                              <p className="text-sm">
                                {t.export.file.numberFormatHint}
                              </p>
                            </PopoverContent>
                          </Popover>
                        </div>
                        <div className="flex flex-wrap gap-2">
                          {NUMBER_FORMAT_OPTIONS.map(formatOption => {
                            const isSelected =
                              fileExportNumberFormat === formatOption
                            return (
                              <button
                                key={formatOption}
                                type="button"
                                aria-pressed={isSelected}
                                onClick={() =>
                                  setFileExportNumberFormat(formatOption)
                                }
                                className={cn(
                                  "inline-flex items-center gap-2 rounded-full border px-3 py-1.5 text-sm transition-colors",
                                  isSelected
                                    ? "border-primary bg-primary text-primary-foreground"
                                    : "border-border bg-muted/40 text-muted-foreground hover:bg-muted hover:text-foreground",
                                )}
                              >
                                {t.export.file.numberFormats[formatOption]}
                              </button>
                            )
                          })}
                        </div>
                      </div>
                    </div>

                    {exportTemporalCapabilities.hasDate ? (
                      <div className="space-y-2">
                        <Label>{t.settings.dateFormat}</Label>
                        <div
                          role="group"
                          aria-label={t.settings.dateFormat}
                          className="flex flex-wrap gap-2"
                        >
                          {FILE_EXPORT_DATE_FORMAT_PRESETS.map(preset => {
                            const isSelected =
                              fileExportDateFormatPreset === preset.key
                            return (
                              <button
                                key={preset.key}
                                type="button"
                                aria-pressed={isSelected}
                                onClick={() => {
                                  setFileExportDateFormatPreset(preset.key)
                                  setFileExportDateFormat(preset.value)
                                }}
                                className={cn(
                                  "inline-flex items-center gap-2 rounded-full border px-3 py-1.5 text-sm transition-colors",
                                  isSelected
                                    ? "border-primary bg-primary text-primary-foreground"
                                    : "border-border bg-muted/40 text-muted-foreground hover:bg-muted hover:text-foreground",
                                )}
                              >
                                {
                                  t.export.file.dateFormats.presets[
                                    preset.labelKey
                                  ]
                                }
                              </button>
                            )
                          })}
                          <button
                            type="button"
                            data-testid="file-export-date-format-custom"
                            aria-pressed={
                              fileExportDateFormatPreset === "CUSTOM"
                            }
                            onClick={() =>
                              setFileExportDateFormatPreset("CUSTOM")
                            }
                            className={cn(
                              "inline-flex items-center gap-2 rounded-full border px-3 py-1.5 text-sm transition-colors",
                              fileExportDateFormatPreset === "CUSTOM"
                                ? "border-primary bg-primary text-primary-foreground"
                                : "border-border bg-muted/40 text-muted-foreground hover:bg-muted hover:text-foreground",
                            )}
                          >
                            {t.export.file.dateFormats.presets.custom}
                          </button>
                        </div>
                        {fileExportDateFormatPreset === "CUSTOM" ? (
                          <div className="space-y-1.5 pt-1">
                            <Input
                              id="file-export-date-format"
                              value={fileExportDateFormat}
                              onChange={event =>
                                setFileExportDateFormat(event.target.value)
                              }
                              placeholder={t.settings.dateFormatPlaceholder}
                            />
                            <p className="text-xs text-muted-foreground">
                              {t.export.file.dateFormats.customHint}
                            </p>
                          </div>
                        ) : null}
                      </div>
                    ) : null}

                    {exportTemporalCapabilities.hasDatetime ? (
                      <div className="space-y-2">
                        <Label>{t.settings.datetimeFormat}</Label>
                        <div
                          role="group"
                          aria-label={t.settings.datetimeFormat}
                          className="flex flex-wrap gap-2"
                        >
                          {FILE_EXPORT_DATETIME_FORMAT_PRESETS.map(preset => {
                            const isSelected =
                              fileExportDatetimeFormatPreset === preset.key
                            return (
                              <button
                                key={preset.key}
                                type="button"
                                aria-pressed={isSelected}
                                onClick={() => {
                                  setFileExportDatetimeFormatPreset(preset.key)
                                  setFileExportDatetimeFormat(preset.value)
                                }}
                                className={cn(
                                  "inline-flex items-center gap-2 rounded-full border px-3 py-1.5 text-sm transition-colors",
                                  isSelected
                                    ? "border-primary bg-primary text-primary-foreground"
                                    : "border-border bg-muted/40 text-muted-foreground hover:bg-muted hover:text-foreground",
                                )}
                              >
                                {
                                  t.export.file.datetimeFormats.presets[
                                    preset.labelKey
                                  ]
                                }
                              </button>
                            )
                          })}
                          <button
                            type="button"
                            data-testid="file-export-datetime-format-custom"
                            aria-pressed={
                              fileExportDatetimeFormatPreset === "CUSTOM"
                            }
                            onClick={() =>
                              setFileExportDatetimeFormatPreset("CUSTOM")
                            }
                            className={cn(
                              "inline-flex items-center gap-2 rounded-full border px-3 py-1.5 text-sm transition-colors",
                              fileExportDatetimeFormatPreset === "CUSTOM"
                                ? "border-primary bg-primary text-primary-foreground"
                                : "border-border bg-muted/40 text-muted-foreground hover:bg-muted hover:text-foreground",
                            )}
                          >
                            {t.export.file.datetimeFormats.presets.custom}
                          </button>
                        </div>
                        {fileExportDatetimeFormatPreset === "CUSTOM" ? (
                          <div className="space-y-1.5 pt-1">
                            <Input
                              id="file-export-datetime-format"
                              value={fileExportDatetimeFormat}
                              onChange={event =>
                                setFileExportDatetimeFormat(event.target.value)
                              }
                              placeholder={t.settings.datetimeFormatPlaceholder}
                            />
                            <p className="text-xs text-muted-foreground">
                              {t.export.file.datetimeFormats.customHint}
                            </p>
                          </div>
                        ) : null}
                      </div>
                    ) : null}
                  </div>
                </CardContent>
                <CardFooter className="flex items-center justify-end gap-2 border-t border-border/60 px-3 py-3 sm:px-6 sm:py-4">
                  <Button
                    variant="ghost"
                    size="sm"
                    onClick={handleCloseFileExportDialog}
                    disabled={isFileExporting}
                    className="inline-flex items-center gap-2"
                  >
                    <X className="h-4 w-4" />
                    {t.common.cancel}
                  </Button>
                  <Button
                    onClick={handleFileExport}
                    disabled={isFileExporting}
                    className="whitespace-nowrap"
                  >
                    {isFileExporting ? (
                      <LoadingSpinner className="mr-2 h-4 w-4" />
                    ) : (
                      <FileUp className="mr-2 h-4 w-4" />
                    )}
                    {isFileExporting
                      ? t.common.loading
                      : t.export.file.exportAction}
                  </Button>
                </CardFooter>
              </Card>
            </motion.div>
          </motion.div>
        )}
      </AnimatePresence>
    )
  }

  const renderFileImportDialog = () => {
    const requiresProducts =
      fileImportFeature &&
      (FEATURE_PRODUCT_MAP[fileImportFeature]?.length ?? 0) > 0
    const availableImportTemplates = importTemplates ?? []
    const filteredTemplates = availableImportTemplates.filter(template => {
      if (!template.id) {
        return false
      }
      if (!fileImportFeature) {
        return true
      }
      return (
        template.feature === fileImportFeature &&
        (!fileImportProduct ||
          isTemplateForProduct(template, fileImportProduct))
      )
    })
    const templateOptions = [
      ...filteredTemplates.map(template => ({
        value: String(template.id),
        label: template.name,
      })),
      {
        value: CREATE_IMPORT_TEMPLATE_OPTION,
        label: t.export.templates.templateCreateOption,
        icon: PlusCircle,
      },
    ]
    const hasTemplateOptions = filteredTemplates.length > 0
    const selectedTemplateValues = fileImportTemplate
      ? [fileImportTemplate.id]
      : []

    const allowedEntityTypes = getImportEntityTypes(fileImportProduct)
    const importEntities = (entities ?? []).filter(
      entity =>
        entity.name && entity.id && allowedEntityTypes.includes(entity.type),
    )
    const selectedImportEntityId = importEntities.find(
      entity => entity.name === fileImportSelectedEntity,
    )?.id

    const showEntitySelector =
      Boolean(
        fileImportUseAi || fileImportTemplate || canAutoImportWithoutTemplate,
      ) &&
      (fileImportFeature === "POSITION" || fileImportFeature === "TRANSACTIONS")
    const isCreatingEntity = fileImportEntityMode === "new"

    const analysisTexts = t.export.fileImport.analysis
    const formatTexts = t.export.fileImport.formatOptions
    const getImportFieldLabel = (fieldKey: string) => {
      const lookupKey = IMPORT_FIELD_LABEL_KEY_ALIASES[fieldKey] ?? fieldKey
      return templateFieldLabels[lookupKey] ?? fieldKey
    }
    const matchingTemplateIds = fileImportAnalysis?.matching_templates ?? []
    const bestMatchTemplate = matchingTemplateIds
      .map(id => filteredTemplates.find(template => template.id === id))
      .find(template => template !== undefined)
    const selectedImportTemplate = fileImportTemplate
      ? (availableImportTemplates.find(
          template => template.id === fileImportTemplate.id,
        ) ?? null)
      : null
    const selectedTemplateMatches =
      !!selectedImportTemplate?.id &&
      matchingTemplateIds.includes(selectedImportTemplate.id)
    const detectedDateFormat = fileImportAnalysis?.date_format || null
    const typedDateFormat =
      fileImportDateFormat.trim() || fileImportDatetimeFormat.trim()
    const dateFormatSummary =
      typedDateFormat ||
      (detectedDateFormat
        ? formatDetectedDatePattern(detectedDateFormat)
        : formatTexts.automatic)
    const formatsDetected =
      (!typedDateFormat && !!detectedDateFormat) ||
      !!fileImportAnalysis?.number_format
    const datePlaceholder =
      detectedDateFormat && detectedDateFormat !== "ISO"
        ? detectedDateFormat
        : t.settings.dateFormatPlaceholder

    const renderFileImportAnalysis = () => {
      if (!fileImportFile || !fileImportProduct) return null
      if (isAnalyzingImportFile) {
        return (
          <div className="flex items-center gap-2 text-xs text-muted-foreground">
            <LoadingSpinner className="h-3.5 w-3.5" />
            {analysisTexts.analyzing}
          </div>
        )
      }
      if (fileImportAnalysisError) {
        const errorMessage =
          fileImportAnalysisError === "pdf_no_text"
            ? t.errors.PDF_NO_TEXT_LAYER
            : fileImportAnalysisError === "no_table"
              ? t.errors.NO_TABLE_FOUND
              : fileImportAnalysisError === "unsupported"
                ? t.errors.UNSUPPORTED_FILE_FORMAT
                : analysisTexts.error
        return <p className="text-xs text-red-500">{errorMessage}</p>
      }
      if (!fileImportAnalysis) return null
      if (selectedImportTemplate && selectedTemplateMatches) {
        return (
          <div className="flex items-center gap-2 rounded-md border border-emerald-500/30 bg-emerald-500/5 px-3 py-2 text-xs text-emerald-700 dark:text-emerald-400">
            <Check className="h-4 w-4 shrink-0" />
            <span>
              {analysisTexts.matched.replace(
                "{template}",
                selectedImportTemplate.name,
              )}
            </span>
          </div>
        )
      }
      const createFromFileButton = (
        <Button
          type="button"
          size="sm"
          variant={
            selectedImportTemplate || canAutoImportWithoutTemplate
              ? "outline"
              : "default"
          }
          onClick={handleCreateTemplateFromFile}
        >
          <Sparkles className="mr-2 h-4 w-4" />
          {analysisTexts.createFromFile}
        </Button>
      )
      if (selectedImportTemplate) {
        return (
          <div className="space-y-2 rounded-md border border-amber-500/30 bg-amber-500/5 px-3 py-2">
            <div className="flex items-start gap-2 text-xs text-amber-700 dark:text-amber-400">
              <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
              <span>
                {analysisTexts.mismatch.replace(
                  "{template}",
                  selectedImportTemplate.name,
                )}
              </span>
            </div>
            <div className="flex flex-wrap gap-2">
              {bestMatchTemplate?.id ? (
                <Button
                  type="button"
                  size="sm"
                  onClick={() =>
                    selectFileImportTemplate(bestMatchTemplate.id ?? null)
                  }
                >
                  {analysisTexts.useTemplate.replace(
                    "{template}",
                    bestMatchTemplate.name,
                  )}
                </Button>
              ) : canAutoImportWithoutTemplate ? (
                <Button
                  type="button"
                  size="sm"
                  onClick={() => selectFileImportTemplate(null)}
                >
                  {analysisTexts.useAutoDetect}
                </Button>
              ) : null}
              {createFromFileButton}
            </div>
          </div>
        )
      }
      if (canAutoImportWithoutTemplate) {
        return (
          <div className="space-y-2.5 rounded-md border border-emerald-500/30 bg-emerald-500/5 px-3 py-2.5">
            <div className="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
              <div className="space-y-0.5 text-xs">
                <p className="flex items-center gap-1.5 font-medium text-emerald-700 dark:text-emerald-400">
                  <Check className="h-4 w-4 shrink-0" />
                  <span>{analysisTexts.autoReady}</span>
                </p>
                <p className="text-muted-foreground">
                  {analysisTexts.recognized
                    .replace(
                      "{count}",
                      String(fileImportAnalysis.fields.length),
                    )
                    .replace(
                      "{total}",
                      String(fileImportAnalysis.headers.length),
                    )}
                </p>
              </div>
              {createFromFileButton}
            </div>
            <div className="flex flex-wrap gap-1.5">
              {fileImportAnalysis.fields.map(item => (
                <span
                  key={item.field}
                  className="inline-flex max-w-full min-w-0 items-center gap-1 rounded-full border border-border/70 bg-background/80 px-2 py-0.5 text-[11px] text-foreground"
                >
                  <span className="shrink-0 font-medium">
                    {getImportFieldLabel(item.field)}
                  </span>
                  <span className="truncate text-muted-foreground">
                    ← {item.name}
                  </span>
                </span>
              ))}
            </div>
            {needsAutoCurrencyFallback ? (
              <div className="flex flex-wrap items-center gap-2 border-t border-emerald-500/20 pt-2 text-xs">
                <Label
                  htmlFor="file-import-currency"
                  className="mb-0 text-xs font-medium"
                >
                  {analysisTexts.currencyLabel}
                </Label>
                <select
                  id="file-import-currency"
                  value={fileImportAutoCurrency}
                  onChange={event =>
                    setFileImportAutoCurrency(event.target.value)
                  }
                  className="h-7 rounded-md border border-input bg-background px-2 text-xs shadow-xs focus-visible:outline-hidden focus-visible:ring-2 focus-visible:ring-ring"
                >
                  {currencyOptions.map(code => (
                    <option key={code} value={code}>
                      {code}
                    </option>
                  ))}
                </select>
                <span className="text-muted-foreground">
                  {fileImportAnalysis.detected_currency
                    ? analysisTexts.currencyDetectedHint
                    : analysisTexts.currencyDefaultHint}
                </span>
              </div>
            ) : null}
          </div>
        )
      }
      const missingLabels = unresolvableMissingFields
        .map(getImportFieldLabel)
        .join(", ")
      return (
        <div className="flex flex-col gap-3 rounded-md border border-primary/30 bg-primary/5 px-3 py-2.5 sm:flex-row sm:items-center sm:justify-between">
          <div className="space-y-0.5 text-xs">
            <p className="font-medium text-foreground">
              {analysisTexts.noMatch}
            </p>
            <p className="text-muted-foreground">
              {analysisTexts.recognized
                .replace("{count}", String(fileImportAnalysis.fields.length))
                .replace("{total}", String(fileImportAnalysis.headers.length))}
            </p>
            {missingLabels ? (
              <p className="text-amber-600 dark:text-amber-400">
                {analysisTexts.missingRequired.replace(
                  "{fields}",
                  missingLabels,
                )}
              </p>
            ) : null}
          </div>
          {createFromFileButton}
        </div>
      )
    }

    const aiTexts = t.export.fileImport.ai
    const renderFileImportAi = () => {
      if (!fileImportFeature) return null
      const suggestAi =
        !fileImportUseAi &&
        (fileImportAnalysisError === "pdf_no_text" ||
          fileImportAnalysisError === "no_table" ||
          unresolvableMissingFields.length > 0)
      return (
        <div
          className={cn(
            "space-y-3 rounded-md border px-3 py-3",
            fileImportUseAi
              ? "border-primary/40 bg-primary/5"
              : "border-border/60",
          )}
        >
          <div className="flex items-start justify-between gap-3">
            <Label
              htmlFor="file-import-use-ai"
              className="mb-0 flex flex-col space-y-1"
            >
              <span className="flex items-center gap-1.5 font-medium">
                <Sparkles className="h-4 w-4 text-primary" />
                {aiTexts.toggle}
              </span>
              <span className="text-xs font-normal text-muted-foreground">
                {suggestAi ? aiTexts.suggest : aiTexts.hint}
              </span>
            </Label>
            <Switch
              id="file-import-use-ai"
              checked={fileImportUseAi}
              onCheckedChange={checked => {
                setFileImportUseAi(checked)
                clearFileImportError("template")
              }}
            />
          </div>
          {fileImportUseAi ? (
            <div className="space-y-2">
              <p className="text-xs text-muted-foreground">
                {aiTexts.disclosure}
              </p>
              <CollapsibleNotes
                id="file-import-ai-instructions"
                label={aiTexts.instructionsLabel}
                value={fileImportAiInstructions}
                maxLength={1000}
                rows={2}
                placeholder={aiTexts.instructionsPlaceholder}
                onChange={setFileImportAiInstructions}
              />
            </div>
          ) : null}
        </div>
      )
    }

    return (
      <AnimatePresence>
        {isFileImportDialogOpen && (
          <motion.div
            className="fixed inset-0 z-10000 flex items-center justify-center bg-black/60 p-2 sm:p-3 lg:p-6"
            initial={{ opacity: 0 }}
            animate={{ opacity: 1 }}
            exit={{ opacity: 0 }}
            transition={{ duration: 0.2, ease: "easeOut" }}
          >
            <motion.div
              initial={{ opacity: 0, scale: 0.95, y: 10 }}
              animate={{ opacity: 1, scale: 1, y: 0 }}
              exit={{ opacity: 0, scale: 0.95, y: 10 }}
              transition={{ duration: 0.2, ease: "easeOut" }}
              className="w-full max-w-3xl min-w-0"
            >
              <Card className="flex max-h-[90vh] w-full min-w-0 flex-col overflow-hidden">
                <CardContent className="min-w-0 flex-1 space-y-4 overflow-y-auto px-3 py-3 sm:space-y-6 sm:px-6 sm:py-5">
                  <div className="space-y-1">
                    <h2 className="text-lg font-semibold">
                      {t.export.fileImport.dialogTitle}
                    </h2>
                    <p className="text-sm text-muted-foreground">
                      {t.export.fileImport.dialogDescription}
                    </p>
                    <div className="flex items-start gap-2">
                      <AlertTriangle className="h-4 w-4 shrink-0 mt-0.5 text-yellow-600 dark:text-yellow-500" />
                      <p className="text-xs italic text-muted-foreground">
                        {t.export.fileImport.additiveDisclaimer}
                      </p>
                    </div>
                  </div>

                  <div className="space-y-4">
                    {renderFileImportFeatureSelector()}

                    {requiresProducts ? (
                      <div className="space-y-1.5 sm:space-y-2">
                        <div className="flex flex-wrap items-center justify-between gap-x-2 gap-y-0.5">
                          <Label className="mb-0">
                            {t.export.fileImport.productsLabel}
                            <span className="ml-1 text-red-500">*</span>
                          </Label>
                          <span className="text-xs text-muted-foreground">
                            {t.export.fileImport.productsHint}
                          </span>
                        </div>
                        {renderProductPills(
                          fileImportProductOptions,
                          product => fileImportProduct === product,
                          selectFileImportProduct,
                          Boolean(fileImportErrors.product),
                        )}
                        {fileImportErrors.product ? (
                          <p className="text-xs text-red-500">
                            {fileImportErrors.product}
                          </p>
                        ) : null}
                      </div>
                    ) : fileImportFeature ? (
                      <p className="text-xs text-muted-foreground">
                        {t.export.fileImport.productsInfo}
                      </p>
                    ) : null}

                    <div className="space-y-1.5 sm:space-y-2">
                      <Label htmlFor="file-import-input">
                        {t.export.fileImport.fileLabel}
                        <span className="ml-1 text-red-500">*</span>
                      </Label>
                      <input
                        ref={fileImportInputRef}
                        id="file-import-input"
                        type="file"
                        accept={FILE_IMPORT_ACCEPT}
                        className="hidden"
                        onChange={event => {
                          const nextFile = event.target.files?.[0] ?? null
                          setFileImportFile(nextFile)
                          if (nextFile && isAiOnlyImportFile(nextFile)) {
                            setFileImportUseAi(true)
                          }
                          clearFileImportError("file")
                        }}
                      />
                      <div
                        className={cn(
                          "flex min-w-0 flex-col gap-3 rounded-md border border-dashed border-border/70 bg-muted/30 px-4 py-3 text-sm transition-colors sm:flex-row sm:items-center sm:justify-between",
                          isDraggingFile
                            ? "border-primary bg-primary/5"
                            : fileImportErrors.file
                              ? "border-red-500 bg-red-500/5"
                              : "hover:border-border",
                        )}
                        onDragOver={event => {
                          event.preventDefault()
                          event.stopPropagation()
                          setIsDraggingFile(true)
                        }}
                        onDragEnter={event => {
                          event.preventDefault()
                          event.stopPropagation()
                          setIsDraggingFile(true)
                        }}
                        onDragLeave={event => {
                          event.preventDefault()
                          event.stopPropagation()
                          setIsDraggingFile(false)
                        }}
                        onDrop={event => {
                          event.preventDefault()
                          event.stopPropagation()
                          setIsDraggingFile(false)
                          const droppedFile =
                            event.dataTransfer.files?.[0] ?? null
                          if (droppedFile) {
                            setFileImportFile(droppedFile)
                            if (isAiOnlyImportFile(droppedFile)) {
                              setFileImportUseAi(true)
                            }
                            clearFileImportError("file")
                          }
                        }}
                      >
                        <Button
                          type="button"
                          variant="outline"
                          className="w-full shrink-0 sm:w-auto"
                          onClick={() => fileImportInputRef.current?.click()}
                        >
                          <FileUp className="mr-2 h-4 w-4" />
                          {fileImportFile
                            ? t.export.fileImport.fileButtonChange
                            : t.export.fileImport.fileButton}
                        </Button>
                        <div className="flex min-w-0 flex-1 flex-col text-left sm:text-right">
                          <span
                            className={cn(
                              "truncate text-sm",
                              fileImportFile
                                ? "text-foreground"
                                : "text-muted-foreground",
                            )}
                          >
                            {fileImportFile
                              ? fileImportFile.name
                              : t.export.fileImport.filePlaceholder}
                          </span>
                          <span className="text-xs text-muted-foreground">
                            {fileImportFile
                              ? t.export.fileImport.fileHintSelected
                              : t.export.fileImport.fileHint}
                          </span>
                        </div>
                      </div>
                      {fileImportErrors.file ? (
                        <p className="text-xs text-red-500">
                          {fileImportErrors.file}
                        </p>
                      ) : null}
                      {fileImportUseAi ? null : renderFileImportAnalysis()}
                    </div>

                    {renderFileImportAi()}

                    {fileImportUseAi ? null : (
                      <div className="space-y-1.5 sm:space-y-2">
                        <div className="flex items-center gap-2">
                          <Label
                            className="mb-0"
                            htmlFor="file-import-template"
                          >
                            {t.export.fileImport.templateLabel}
                          </Label>
                          <Popover>
                            <PopoverTrigger asChild>
                              <button
                                className="inline-flex rounded text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-hidden focus-visible:ring-2 focus-visible:ring-ring"
                                aria-label={
                                  t.export.templates.templateSelectInfo
                                }
                              >
                                <Info className="h-3.5 w-3.5" />
                              </button>
                            </PopoverTrigger>
                            <PopoverContent side="right" className="w-64">
                              <p className="text-sm">
                                {t.export.templates.templateSelectInfo}
                              </p>
                            </PopoverContent>
                          </Popover>
                        </div>
                        <MultiSelect
                          options={templateOptions}
                          value={selectedTemplateValues}
                          onChange={value => {
                            const nextValue = value[value.length - 1] ?? null
                            if (nextValue === CREATE_IMPORT_TEMPLATE_OPTION) {
                              handleCreateTemplateFromFile()
                              return
                            }
                            selectFileImportTemplate(nextValue)
                          }}
                          placeholder={t.export.fileImport.templatePlaceholder}
                          disabled={!fileImportFeature}
                          closeOnSelect
                          className={cn(
                            fileImportErrors.template
                              ? "[&>div:first-child]:border-red-500 [&>div:first-child]:ring-red-500/50"
                              : undefined,
                          )}
                        />
                        {fileImportErrors.template ? (
                          <p className="text-xs text-red-500">
                            {fileImportErrors.template}
                          </p>
                        ) : !fileImportFeature ? (
                          <p className="text-xs text-muted-foreground">
                            {t.export.fileImport.templateFeatureHint}
                          </p>
                        ) : !fileImportTemplate &&
                          canAutoImportWithoutTemplate ? (
                          <p className="text-xs text-muted-foreground">
                            {t.export.fileImport.templateOptionalHint}
                          </p>
                        ) : !hasTemplateOptions ? (
                          <p className="text-xs text-muted-foreground">
                            {t.export.templates.templateSelectNoOptions}
                          </p>
                        ) : (
                          <p className="text-xs text-muted-foreground">
                            {t.export.fileImport.templateInfo}
                          </p>
                        )}
                      </div>
                    )}

                    {showEntitySelector ? (
                      <div className="space-y-1.5 sm:space-y-2">
                        <div className="flex items-center gap-2">
                          <Label htmlFor="file-import-entity" className="mb-0">
                            {t.export.import.entityLabel}
                          </Label>
                          <Popover>
                            <PopoverTrigger asChild>
                              <button
                                className="inline-flex rounded text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-hidden focus-visible:ring-2 focus-visible:ring-ring"
                                aria-label={t.export.import.entityInfo}
                              >
                                <Info className="h-3.5 w-3.5" />
                              </button>
                            </PopoverTrigger>
                            <PopoverContent side="right" className="w-64">
                              <p className="text-sm">
                                {t.export.import.entityInfo}
                              </p>
                            </PopoverContent>
                          </Popover>
                        </div>
                        <div className="flex items-stretch gap-2">
                          <div className="min-w-0 flex-1">
                            {isCreatingEntity ? (
                              <Input
                                id="file-import-entity-input"
                                value={fileImportCustomEntity}
                                placeholder={t.export.import.entityPlaceholder}
                                onChange={event => {
                                  setFileImportCustomEntity(event.target.value)
                                  clearFileImportError("entity")
                                }}
                                className={cn(
                                  fileImportErrors.entity
                                    ? "border-red-500 focus-visible:ring-red-500"
                                    : undefined,
                                )}
                              />
                            ) : (
                              <EntitySelector
                                id="file-import-entity"
                                entities={importEntities}
                                selectedEntityIds={
                                  selectedImportEntityId
                                    ? [selectedImportEntityId]
                                    : []
                                }
                                onSelectionChange={ids => {
                                  setFileImportSelectedEntity(
                                    importEntities.find(
                                      entity => entity.id === ids[0],
                                    )?.name ?? "",
                                  )
                                  clearFileImportError("entity")
                                }}
                                singleSelect
                                placeholder={t.export.import.entityPlaceholder}
                                className={cn(
                                  "max-w-none",
                                  fileImportErrors.entity
                                    ? "border-red-500 ring-red-500/50"
                                    : undefined,
                                )}
                              />
                            )}
                          </div>
                          <Button
                            type="button"
                            variant="outline"
                            size="icon"
                            onClick={() => {
                              clearFileImportError("entity")
                              if (isCreatingEntity) {
                                setFileImportEntityMode("select")
                                setFileImportCustomEntity("")
                              } else {
                                setFileImportEntityMode("new")
                                setFileImportSelectedEntity("")
                              }
                            }}
                            className="h-10 w-10 shrink-0"
                            title={
                              isCreatingEntity
                                ? t.common.cancel
                                : t.export.import.entityCreateOption
                            }
                          >
                            {isCreatingEntity ? (
                              <X className="h-4 w-4" />
                            ) : (
                              <Plus className="h-4 w-4" />
                            )}
                          </Button>
                        </div>
                        {fileImportErrors.entity ? (
                          <p className="text-xs text-red-500">
                            {fileImportErrors.entity}
                          </p>
                        ) : (
                          <p className="text-xs text-muted-foreground">
                            {t.export.import.entityInfo}
                          </p>
                        )}
                      </div>
                    ) : null}

                    {fileImportUseAi ? null : (
                      <div className="min-w-0 rounded-md border border-border/60">
                        <button
                          type="button"
                          aria-expanded={showFileImportFormatOptions}
                          onClick={() =>
                            setShowFileImportFormatOptions(prev => !prev)
                          }
                          className="flex w-full min-w-0 items-center justify-between gap-3 px-3 py-2 text-left text-sm"
                        >
                          <span className="shrink-0 font-medium">
                            {formatTexts.title}
                          </span>
                          <span className="flex min-w-0 items-center gap-2 text-xs text-muted-foreground">
                            {formatsDetected ? (
                              <span title={formatTexts.detected}>
                                <Sparkles className="h-3.5 w-3.5 shrink-0 text-primary" />
                              </span>
                            ) : null}
                            <span className="truncate">
                              {formatTexts.dates}: {dateFormatSummary} ·{" "}
                              {formatTexts.decimals}:{" "}
                              {
                                t.export.fileImport.numberFormats[
                                  fileImportNumberFormat
                                ]
                              }
                            </span>
                            {showFileImportFormatOptions ? (
                              <ChevronUp className="h-4 w-4 shrink-0" />
                            ) : (
                              <ChevronDown className="h-4 w-4 shrink-0" />
                            )}
                          </span>
                        </button>
                        {showFileImportFormatOptions ? (
                          <div className="space-y-3 border-t border-border/60 px-3 py-3">
                            <div className="grid gap-2.5 sm:gap-3 lg:grid-cols-3">
                              <div className="space-y-1.5 sm:space-y-2">
                                <Label htmlFor="file-import-date-format">
                                  {t.settings.dateFormat}
                                </Label>
                                <Input
                                  id="file-import-date-format"
                                  value={fileImportDateFormat}
                                  onChange={event =>
                                    setFileImportDateFormat(event.target.value)
                                  }
                                  placeholder={datePlaceholder}
                                />
                              </div>
                              <div className="space-y-1.5 sm:space-y-2">
                                <Label htmlFor="file-import-datetime-format">
                                  {t.settings.datetimeFormat}
                                </Label>
                                <Input
                                  id="file-import-datetime-format"
                                  value={fileImportDatetimeFormat}
                                  onChange={event =>
                                    setFileImportDatetimeFormat(
                                      event.target.value,
                                    )
                                  }
                                  placeholder={
                                    t.settings.datetimeFormatPlaceholder
                                  }
                                />
                              </div>
                              <div className="space-y-1.5 sm:space-y-2">
                                <Label>
                                  {t.export.fileImport.numberFormatLabel}
                                </Label>
                                <div className="grid grid-cols-2 gap-2">
                                  {NUMBER_FORMAT_OPTIONS.map(formatOption => (
                                    <button
                                      key={formatOption}
                                      type="button"
                                      onClick={() =>
                                        setFileImportNumberFormat(formatOption)
                                      }
                                      className={cn(
                                        "rounded-md border px-3 py-2 text-sm font-medium transition-colors",
                                        fileImportNumberFormat === formatOption
                                          ? "border-primary bg-primary text-primary-foreground shadow-xs"
                                          : "border-border/70 text-muted-foreground hover:border-border hover:text-foreground",
                                      )}
                                    >
                                      {
                                        t.export.fileImport.numberFormats[
                                          formatOption
                                        ]
                                      }
                                    </button>
                                  ))}
                                </div>
                                <p className="text-xs text-muted-foreground">
                                  {t.export.fileImport.numberFormatHint}
                                </p>
                              </div>
                            </div>
                            <p className="text-xs text-muted-foreground">
                              {t.export.fileImport.datetimeHint}
                            </p>
                          </div>
                        ) : null}
                      </div>
                    )}
                  </div>
                </CardContent>
                <CardFooter className="flex items-center justify-end gap-2 border-t border-border/60 px-3 py-3 sm:px-6 sm:py-4">
                  {isFileImporting &&
                  fileImportJob.job.status === "running" &&
                  fileImportJob.job.useAi ? (
                    <Button
                      variant="outline"
                      size="sm"
                      data-testid="file-import-background"
                      onClick={fileImportJob.sendToBackground}
                    >
                      {t.export.fileImport.background.continue}
                    </Button>
                  ) : null}
                  <Button
                    variant="ghost"
                    size="sm"
                    onClick={handleCloseFileImportDialog}
                    disabled={isFileImporting}
                    className="inline-flex items-center gap-2"
                  >
                    <X className="h-4 w-4" />
                    {t.common.cancel}
                  </Button>
                  <Button
                    onClick={() => handleFileImport()}
                    disabled={isFileImporting}
                    className="whitespace-nowrap"
                  >
                    {isFileImporting ? (
                      <LoadingSpinner className="mr-2 h-4 w-4 text-current" />
                    ) : (
                      <FileUp className="mr-2 h-4 w-4" />
                    )}
                    {isFileImporting
                      ? t.common.loading
                      : t.export.fileImport.importAction}
                  </Button>
                </CardFooter>
              </Card>
            </motion.div>
          </motion.div>
        )}
      </AnimatePresence>
    )
  }

  return (
    <>
      <motion.div
        className="space-y-8"
        initial={{ opacity: 0, y: 12 }}
        animate={{ opacity: 1, y: 0 }}
        transition={{ duration: 0.2, ease: "easeOut" }}
      >
        <Tabs value={activeTab} className="space-y-6">
          <div className="space-y-4">
            <h1 className="text-3xl font-bold">{t.export.title}</h1>
            <PageTabs
              tabs={pageTabs}
              active={activeTab}
              onChange={setActiveTab}
              layoutId="export-import-tabs"
            />
          </div>

          <TabsContent value="export" className="space-y-6">
            {renderFileExportCard()}
            {renderTemplatesCard(TemplateType.EXPORT)}
          </TabsContent>

          <TabsContent value="import" className="space-y-6">
            {renderFileImportCard()}
            {renderTemplatesCard(TemplateType.IMPORT)}
            <AIImportSettingsCard className={EDGE_CARD} />
          </TabsContent>
        </Tabs>
      </motion.div>

      {renderFileExportDialog()}
      {renderFileImportDialog()}
      {renderImportPreviewDialog()}

      <TemplateManagerDialog
        isOpen={isTemplateDialogOpen}
        onClose={handleCloseTemplatesDialog}
        templates={templatesByType[templateDialogType] ?? []}
        templateType={templateDialogType}
        templateFields={templateFields}
        isLoadingTemplates={templatesLoading[templateDialogType]}
        isLoadingFields={isLoadingTemplateFields}
        onCreate={handleCreateTemplate}
        onUpdate={handleUpdateTemplate}
        onDelete={handleDeleteTemplate}
        onSuggestFields={suggestTemplateFields}
        createPreset={templateCreatePreset}
        featureLabels={featureLabels}
        productLabels={productTypeLabels}
        t={t}
      />

      <ErrorDetailsDialog
        isOpen={showErrorDetails}
        errors={importErrors || []}
        onClose={handleCloseErrorDetails}
        description={
          importErrorsContext === "preview"
            ? t.importErrors.previewDescription
            : t.importErrors.description
        }
      />
    </>
  )
}
